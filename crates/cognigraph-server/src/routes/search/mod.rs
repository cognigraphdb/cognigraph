use axum::Router;
use axum::routing::post;

use cognigraph_cache::QueryCache;

use crate::error::AppError;
use crate::state::AppState;

mod basic;
mod bm25_evidence;
mod graph_augmented;
mod graph_seeds;
#[cfg(feature = "enterprise")]
mod graph_warnings;
mod hybrid;
mod parent_hits;
mod semantic;

#[cfg(test)]
mod embedding_field_tests;

use basic::{raw_query, text_search, vector_search};
use graph_augmented::graph_augmented_search;
use hybrid::hybrid_search;
use semantic::semantic_search;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/vector", post(vector_search))
        .route("/text", post(text_search))
        .route("/query", post(raw_query))
        .route("/semantic", post(semantic_search))
        .route("/hybrid", post(hybrid_search))
        .route("/graph-augmented", post(graph_augmented_search))
}

// ---------------------------------------------------------------------------
// Shared request defaults
// ---------------------------------------------------------------------------

fn default_embeddings_collection() -> String {
    "embeddings".into()
}

/// The id of a search response row, fresh or cached: its resolved
/// `document_id`, else the `_id` of the document it carries.
fn row_doc_id(row: &serde_json::Value) -> Option<&str> {
    row.get("document_id")
        .and_then(|v| v.as_str())
        .or_else(|| row.pointer("/document/_id").and_then(|v| v.as_str()))
}

/// How a weak cache hit reorders a fresh answer, on the semantic, hybrid
/// and graph-augmented routes. The cached list was built for another query,
/// so it never adds a row and never changes `score`. Each fresh row gets
/// `fused_score`: `fresh_term(rank, row)` plus, when the cached list also
/// holds the document at rank `r`, `weight / (1 + 0.15 r) / (rrf_k + r + 1)`
/// (top cached documents keep about full weight, rank 10 about 40%). Rows
/// are sorted by it, equal values keeping the fresh order.
fn reorder_by_cache(
    rows: Vec<serde_json::Value>,
    cached: &[cognigraph_core::SearchHit],
    weight: f64,
    rrf_k: f64,
    fresh_term: impl Fn(usize, &serde_json::Value) -> f64,
) -> Vec<serde_json::Value> {
    let mut cached_terms: std::collections::HashMap<&str, f64> = std::collections::HashMap::new();
    for (rank, hit) in cached.iter().enumerate() {
        if let Some(doc_id) = row_doc_id(&hit.document).filter(|id| !id.is_empty()) {
            let rank_decay = 1.0 / (1.0 + rank as f64 * 0.15);
            *cached_terms.entry(doc_id).or_insert(0.0) +=
                (weight * rank_decay) / (rrf_k + rank as f64 + 1.0);
        }
    }
    let mut fused: Vec<(f64, serde_json::Value)> = rows
        .into_iter()
        .enumerate()
        .map(|(rank, mut row)| {
            let cached = row_doc_id(&row)
                .and_then(|id| cached_terms.get(id))
                .copied()
                .unwrap_or(0.0);
            let score = fresh_term(rank, &row) + cached;
            row["fused_score"] = serde_json::json!(score);
            (score, row)
        })
        .collect();
    // Stable: equal fused values keep the fresh order.
    fused.sort_by(|a, b| b.0.total_cmp(&a.0));
    fused.into_iter().map(|(_, row)| row).collect()
}

/// Search rows leave out each document's stored vector (its top-level
/// `embedding` field). Native reads already leave it out; this keeps any
/// backend's rows, and so every cache entry, without one.
fn drop_embedding(document: &mut serde_json::Value) {
    if let Some(fields) = document.as_object_mut() {
        fields.remove("embedding");
    }
}

/// [`drop_embedding`] on the `document` of every response row.
fn drop_row_embeddings(rows: &mut [serde_json::Value]) {
    for row in rows {
        if let Some(document) = row.get_mut("document") {
            drop_embedding(document);
        }
    }
}

/// The id and document a vector hit stands for.
///
/// A hit whose `document_id` names an existing document in another
/// collection is a chunk→source pointer and resolves to that document. Every
/// other hit is its own document under its own `_id`: a `document_id` without
/// `/`, one naming the hit's own collection, or one naming no existing
/// document is ordinary application data (documents stored with an inline
/// embedding often carry an external id in that field). A chunk whose source
/// is gone is therefore returned as itself.
///
/// A pointer whose read fails is an error: answering with the hit itself, or
/// with no document, would look like a complete result.
async fn resolve_hit(
    backend: &dyn cognigraph_core::GraphBackend,
    hit: &serde_json::Value,
) -> Result<Resolved, cognigraph_core::CogniGraphError> {
    if let Some(source) = pointed_source(backend, hit).await? {
        return Ok(source);
    }
    Ok(match own_id(hit) {
        Some(id) => (Some(id), Some(hit.clone())),
        None => (None, None),
    })
}

/// `resolve_hit` for a hit the caller owns: a hit that is its own document
/// is moved into the answer rather than copied.
async fn resolve_owned_hit(
    backend: &dyn cognigraph_core::GraphBackend,
    hit: serde_json::Value,
) -> Result<Resolved, cognigraph_core::CogniGraphError> {
    if let Some(source) = pointed_source(backend, &hit).await? {
        return Ok(source);
    }
    Ok(match own_id(&hit) {
        Some(id) => (Some(id), Some(hit)),
        None => (None, None),
    })
}

/// The id and document a hit resolves to.
type Resolved = (Option<String>, Option<serde_json::Value>);

fn own_id(hit: &serde_json::Value) -> Option<String> {
    hit.get("_id").and_then(|v| v.as_str()).map(str::to_string)
}

/// The source document a chunk hit points at, when it exists in another
/// collection. A missing document or collection, or a collection the API
/// does not expose, is not a pointer; any other failed read is an error.
async fn pointed_source(
    backend: &dyn cognigraph_core::GraphBackend,
    hit: &serde_json::Value,
) -> Result<Option<Resolved>, cognigraph_core::CogniGraphError> {
    use cognigraph_core::CogniGraphError;
    let own_collection = hit
        .get("_id")
        .and_then(|v| v.as_str())
        .and_then(|id| id.split_once('/'))
        .map(|(c, _)| c);
    let Some((collection, key)) = hit
        .get("document_id")
        .and_then(|v| v.as_str())
        .and_then(|pointer| pointer.split_once('/'))
    else {
        return Ok(None);
    };
    if Some(collection) == own_collection {
        return Ok(None);
    }
    match backend.get_document(collection, key).await {
        Ok(Some(source)) => Ok(Some((Some(format!("{collection}/{key}")), Some(source)))),
        Ok(None)
        | Err(CogniGraphError::CollectionNotFound(_))
        | Err(CogniGraphError::Forbidden(_)) => Ok(None),
        Err(error) => Err(error),
    }
}
fn default_threshold() -> f64 {
    0.7
}
fn default_limit() -> usize {
    10
}

/// Largest result count any search route returns, and the largest number of
/// vector seeds the graph-augmented route expands.
pub(crate) const MAX_SEARCH_LIMIT: usize = 1_000;

/// Largest number of graph facts the graph-augmented route returns.
pub(crate) const MAX_GRAPH_FACTS_LIMIT: usize = 10_000;

/// Reads never return a document's stored vector, in any storage mode, so
/// a request that asks for one is refused rather than answered without it.
fn refuse_include_embedding(include_embedding: bool) -> Result<(), AppError> {
    if include_embedding {
        return Err(invalid(
            "`include_embedding` is not supported: reads never return a document's \
             stored vector; export a snapshot to read it"
                .into(),
        ));
    }
    Ok(())
}

/// Refuse a caller-supplied count above its cap with a validation error.
fn check_limit(name: &str, value: usize, max: usize) -> Result<(), AppError> {
    if value > max {
        return Err(AppError(cognigraph_core::CogniGraphError::ValidationError(
            format!("`{name}` is {value}; the maximum is {max}"),
        )));
    }
    Ok(())
}

fn invalid(message: String) -> AppError {
    AppError(cognigraph_core::CogniGraphError::ValidationError(message))
}

/// Cosine similarity lies in [-1, 1]; a threshold outside it accepts every
/// match or none.
fn check_threshold(threshold: f64) -> Result<(), AppError> {
    if !(-1.0..=1.0).contains(&threshold) {
        return Err(invalid(format!(
            "`threshold` is {threshold}; it must be between -1 and 1"
        )));
    }
    Ok(())
}

/// A rank-fusion constant divides every rank term: zero or less makes a term
/// infinite or negative.
fn check_rrf_k(rrf_k: f64) -> Result<(), AppError> {
    if rrf_k <= 0.0 {
        return Err(invalid(format!(
            "`rrf_k` is {rrf_k}; it must be greater than 0"
        )));
    }
    Ok(())
}

/// A negative fusion weight ranks a leg's best matches last.
fn check_weight(name: &str, weight: f64) -> Result<(), AppError> {
    if weight < 0.0 {
        return Err(invalid(format!(
            "`{name}` is {weight}; it must be at least 0"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Helper: require embedder or return error
// ---------------------------------------------------------------------------

fn require_embedder(
    state: &AppState,
) -> Result<&dyn cognigraph_embeddings::EmbeddingProvider, AppError> {
    state
        .embedder
        .as_deref()
        .ok_or_else(|| AppError(crate::provider_failure::embedding_not_configured()))
}

async fn embed_query(
    embedder: &dyn cognigraph_embeddings::EmbeddingProvider,
    query: &str,
) -> Result<Vec<f64>, AppError> {
    let vectors = embedder
        .embed_as(&[query], cognigraph_embeddings::InputKind::Query)
        .await
        .map_err(|e| {
            AppError(crate::provider_failure::embedding_failure(
                "query embedding",
                &e,
            ))
        })?;

    vectors.into_iter().next().ok_or_else(|| {
        AppError(crate::provider_failure::embedding_failure(
            "query embedding",
            &anyhow::anyhow!("the provider returned no vectors"),
        ))
    })
}

/// Embed a query with cache support. Checks the cache first; on miss,
/// embeds via the provider and stores the result. The cache is keyed on the
/// exact query text and the provider's query identity (the model and how it
/// marks a query), so turning input hints on or off never replays a vector
/// made the other way. A cached vector is used, and a fresh one stored, only
/// when it is non-empty and has the provider's dimension (when the provider
/// states one); anything else is a miss and is never cached.
async fn embed_query_cached(
    embedder: &dyn cognigraph_embeddings::EmbeddingProvider,
    cache: Option<&dyn QueryCache>,
    query: &str,
) -> Result<Vec<f64>, AppError> {
    let identity = embedder.query_identity();
    let model = identity.as_str();
    let usable = |vector: &[f64]| {
        !vector.is_empty() && embedder.dimension().is_none_or(|d| vector.len() == d)
    };

    if let Some(c) = cache
        && let Some(cached) = c.get_embedding(query, model).await
        && usable(&cached)
    {
        cognigraph_core::scoring::check_query_vector_range(&cached)?;
        return Ok(cached);
    }

    let embedding = embed_query(embedder, query).await?;
    cognigraph_core::scoring::check_query_vector_range(&embedding)?;

    if let Some(c) = cache
        && usable(&embedding)
    {
        c.put_embedding(query, model, embedding.clone()).await;
    }

    Ok(embedding)
}

/// `graph.embed` for a script: the vector a search route makes of the same
/// text, from the same cache. The script runs on a thread of its own, outside
/// the request's tenant, so each call enters `context` again.
pub(super) fn script_embedder(
    state: &AppState,
    context: &crate::tenancy::TenantContext,
) -> Option<cognigraph_lua::Embedder> {
    let embedder = state.embedder.clone()?;
    let (cache, context) = (state.cache.clone(), context.clone());
    Some(std::sync::Arc::new(move |text: String| {
        let (embedder, cache) = (embedder.clone(), cache.clone());
        Box::pin(context.clone().scope(async move {
            let vector = embed_query_cached(&*embedder, cache.as_deref(), &text).await;
            vector.map_err(|error| error.0)
        }))
    }))
}

#[cfg(test)]
#[path = "limit_tests.rs"]
mod limit_tests;

#[cfg(test)]
#[path = "parameter_tests.rs"]
mod parameter_tests;

#[cfg(test)]
#[path = "hit_resolution_tests.rs"]
mod hit_resolution_tests;

#[cfg(test)]
#[path = "hydration_failure_tests.rs"]
mod hydration_failure_tests;

#[cfg(test)]
#[path = "embedding_cache_tests.rs"]
mod embedding_cache_tests;

#[cfg(test)]
#[path = "input_kind_tests.rs"]
mod input_kind_tests;

#[cfg(test)]
#[path = "query_identity_tests.rs"]
mod query_identity_tests;

#[cfg(test)]
#[path = "result_identity_tests.rs"]
mod result_identity_tests;
