use axum::Router;
use axum::routing::post;

use cognigraph_cache::QueryCache;
use cognigraph_core::CogniGraphError;

use crate::error::AppError;
use crate::state::AppState;

mod basic;
mod graph_augmented;
mod graph_seeds;
#[cfg(feature = "enterprise")]
mod graph_warnings;
mod hybrid;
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

/// Search rows leave out each document's stored vector (its top-level
/// `embedding` field) unless the request sets `include_embedding`: the
/// vector is usually most of a document's size and rarely what a search
/// caller reads. The field is removed before a row is cached, so a cache
/// entry holds no vectors either; the flag is part of the cache key.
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
async fn resolve_hit(
    backend: &dyn cognigraph_core::GraphBackend,
    hit: &serde_json::Value,
) -> (Option<String>, Option<serde_json::Value>) {
    let own_id = hit.get("_id").and_then(|v| v.as_str());
    let own_collection = own_id.and_then(|id| id.split_once('/')).map(|(c, _)| c);
    if let Some(pointer) = hit.get("document_id").and_then(|v| v.as_str())
        && let Some((collection, key)) = pointer.split_once('/')
        && Some(collection) != own_collection
        && let Some(source) = backend.get_document(collection, key).await.ok().flatten()
    {
        return (Some(pointer.to_string()), Some(source));
    }
    match own_id {
        Some(id) => (Some(id.to_string()), Some(hit.clone())),
        None => (None, None),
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

/// Refuse a caller-supplied count above its cap with a validation error.
fn check_limit(name: &str, value: usize, max: usize) -> Result<(), AppError> {
    if value > max {
        return Err(AppError(cognigraph_core::CogniGraphError::ValidationError(
            format!("`{name}` is {value}; the maximum is {max}"),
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
    state.embedder.as_deref().ok_or_else(|| {
        AppError(CogniGraphError::BackendError(
            "No embedding provider configured. Set COGNIGRAPH_EMBEDDING_PROVIDER env var.".into(),
        ))
    })
}

async fn embed_query(
    embedder: &dyn cognigraph_embeddings::EmbeddingProvider,
    query: &str,
) -> Result<Vec<f64>, AppError> {
    let vectors = embedder
        .embed(&[query])
        .await
        .map_err(|e| AppError(CogniGraphError::EmbeddingError(e.to_string())))?;

    vectors.into_iter().next().ok_or_else(|| {
        AppError(CogniGraphError::EmbeddingError(
            "Embedding provider returned no vectors".into(),
        ))
    })
}

/// Embed a query with cache support. Checks the cache first; on miss,
/// embeds via the provider and stores the result.
async fn embed_query_cached(
    embedder: &dyn cognigraph_embeddings::EmbeddingProvider,
    cache: Option<&dyn QueryCache>,
    query: &str,
) -> Result<Vec<f64>, AppError> {
    let model = embedder.model_name();

    if let Some(c) = cache
        && let Some(cached) = c.get_embedding(query, model).await
    {
        return Ok(cached);
    }

    let embedding = embed_query(embedder, query).await?;

    if let Some(c) = cache {
        c.put_embedding(query, model, embedding.clone()).await;
    }

    Ok(embedding)
}

#[cfg(test)]
#[path = "limit_tests.rs"]
mod limit_tests;

#[cfg(test)]
#[path = "hit_resolution_tests.rs"]
mod hit_resolution_tests;
