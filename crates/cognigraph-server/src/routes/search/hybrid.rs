use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use cognigraph_cache::{CacheHit, CacheKey, SearchMode, cache_weight, normalize_query};
use cognigraph_core::{CogniGraphError, VectorSearchOpts};

use crate::error::AppError;
use crate::state::AppState;

use super::bm25_evidence::{Bm25WeightMode, applied_bm25_weight};
use super::parent_hits::{LegRanks, ParentHits};
use super::{
    default_embeddings_collection, default_limit, default_threshold, embed_query_cached,
    require_embedder,
};

// ---------------------------------------------------------------------------
// Hybrid search (Native BM25 + vector search, fused via RRF)
// ---------------------------------------------------------------------------

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct HybridSearchRequest {
    // Query text has its own normalized cache-key component and is the only
    // input eligible for similarity matching. Every other field participates
    // in the structured parameter identity, including future request fields.
    #[serde(skip_serializing)]
    query: String,
    /// Collection whose text fields are searched by Native BM25.
    #[serde(default = "default_documents_collection")]
    documents_collection: String,
    #[serde(default = "default_embeddings_collection")]
    embeddings_collection: String,
    #[serde(default = "default_search_fields")]
    search_fields: Vec<String>,
    #[serde(default = "default_threshold")]
    threshold: f64,
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default = "default_rrf_k")]
    rrf_k: f64,
    /// The BM25 leg's weight. Under the default `evidence` mode it is the
    /// most the leg can count; see [`Bm25WeightMode`].
    #[serde(default = "default_weight")]
    bm25_weight: f64,
    /// Whether the BM25 leg's weight follows the evidence of its own result.
    /// Always part of the cache key, so answers fused before the mode
    /// existed, or under the other mode, are never served for this one.
    #[serde(default)]
    bm25_weight_mode: Bm25WeightMode,
    #[serde(default = "default_weight")]
    vector_weight: f64,
    /// Fold generated side-view (context-expansion Q&A) vectors in as an extra
    /// retrieval leg. Each side-view carries a `document_id` pointer to its
    /// source document, so a side-view match boosts the SOURCE document via the
    /// same RRF parent-collapse the chunk-embedding convention already uses.
    /// Opt-in: the `side_views` collection only exists once generation has run,
    /// and a missing collection would otherwise error rather than no-op.
    #[serde(default)]
    include_side_views: bool,
    #[serde(default = "default_side_views_collection")]
    side_views_collection: String,
    #[serde(default = "default_weight")]
    side_view_weight: f64,
    /// How a leg's several hits for one parent document count; see
    /// [`ParentHits`]. Always part of the cache key: keys made while `sum`
    /// was the default leave the field out and must not match a `best`
    /// search.
    #[serde(default)]
    parent_hits: ParentHits,
    /// Refused when true: reads never return a stored vector.
    #[serde(default)]
    include_embedding: bool,
}

impl HybridSearchRequest {
    fn cache_key(&self) -> cognigraph_core::Result<CacheKey> {
        Ok(CacheKey {
            collection: self.embeddings_collection.clone(),
            search_mode: SearchMode::Hybrid,
            normalized_query: normalize_query(&self.query),
            // Preserve string boundaries and ordered arrays. A versioned
            // representation cannot match the former delimiter-based keys.
            params: serde_json::to_string(&("hybrid-v2", self))?,
        })
    }
}

fn default_documents_collection() -> String {
    "documents".into()
}
fn default_search_fields() -> Vec<String> {
    vec!["content".into(), "title".into()]
}
fn default_rrf_k() -> f64 {
    60.0
}
fn default_weight() -> f64 {
    0.5
}
fn default_side_views_collection() -> String {
    crate::system_collections::SIDE_VIEWS_COLLECTION.into()
}

pub(super) async fn hybrid_search(
    State(state): State<AppState>,
    Json(req): Json<HybridSearchRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    super::refuse_include_embedding(req.include_embedding)?;
    super::check_limit("limit", req.limit, super::MAX_SEARCH_LIMIT)?;
    super::check_threshold(req.threshold)?;
    super::check_rrf_k(req.rrf_k)?;
    super::check_weight("bm25_weight", req.bm25_weight)?;
    super::check_weight("vector_weight", req.vector_weight)?;
    super::check_weight("side_view_weight", req.side_view_weight)?;
    cognigraph_core::text::validate_text_search_fields(&req.search_fields)?;
    if req.search_fields.is_empty() {
        return Err(AppError(cognigraph_core::CogniGraphError::ValidationError(
            "search_fields must contain at least one field".into(),
        )));
    }
    if req.limit == 0 {
        return Ok(Json(serde_json::json!({
            "results": [],
            "count": 0,
        })));
    }
    let embedder = require_embedder(&state)?;
    let cache = state.cache.as_deref();
    let result_generation = cache.map(cognigraph_cache::QueryCache::result_generation);

    let cache_key = req.cache_key()?;

    let query_vector = embed_query_cached(embedder, cache, &req.query).await?;

    // A strong hit is the only cache-only fast path. We retain weaker hits as
    // a weighted third retrieval leg and still execute both fresh legs below.
    let mut assisted_cache: Option<(CacheHit, f64)> = None;
    if let Some(c) = cache
        && let Some(cache_hit) = c.get_results(&cache_key, Some(&query_vector)).await
    {
        let config = c.config();

        if cache_hit.similarity >= config.strong_threshold {
            // The entry is shared with the cache: each served row is copied
            // out of it once.
            let results: Vec<_> = cache_hit
                .results
                .iter()
                .map(|cached| copy_row(&cached.document))
                .collect();
            let mut response = serde_json::Map::new();
            response.insert("count".into(), results.len().into());
            response.insert("results".into(), serde_json::Value::Array(results));
            response.insert("cached".into(), true.into());
            response.insert("cache_similarity".into(), cache_hit.similarity.into());
            // The BM25 weight the cached answer was fused with.
            if let Some(serde_json::Value::Object(meta)) = &cache_hit.meta {
                for field in [APPLIED_FIELD, COVERAGE_FIELD] {
                    if let Some(value) = meta.get(field) {
                        response.insert(field.into(), value.clone());
                    }
                }
            }
            return Ok(Json(serde_json::Value::Object(response)));
        }
        let weight = cache_weight(cache_hit.similarity, config.similarity_floor);
        assisted_cache = Some((cache_hit, weight));
    }

    // Each leg reads three times the limit so that a document ranked low by
    // one leg can still win on the fused score.
    let fetch_limit = req.limit.saturating_mul(3);

    // The three scans run together on the blocking pool. A failed text leg
    // fails the request, as a failed vector leg does. A vector-only answer
    // would look complete and would be stored in the result cache as the
    // answer to this query.
    let vec_opts = VectorSearchOpts {
        threshold: Some(req.threshold),
        limit: fetch_limit,
        model_name: None,
        filter: Vec::new(),
    };
    let (bm25, vec_results, side_views) = {
        let backend = state.backend.clone();
        let documents = req.documents_collection.clone();
        let embeddings = req.embeddings_collection.clone();
        let side_views = req
            .include_side_views
            .then(|| req.side_views_collection.clone());
        let query = req.query.clone();
        let fields = req.search_fields.clone();
        let vector = query_vector.clone();
        crate::offload::off_runtime(move || async move {
            let bm25 = backend
                .text_search_with_coverage(&documents, &query, &fields, fetch_limit)
                .await?;
            let vectors = backend
                .vector_search(&embeddings, &vector, &vec_opts)
                .await?;
            // Side-view leg (opt-in): generated Q&A vectors, each pointing
            // at its source document via `document_id`. Best-effort and
            // additive: a missing side_views collection (none generated yet)
            // contributes nothing rather than failing the search, so the leg
            // can be left on for collections that may or may not have
            // side-views.
            let side_views = match side_views {
                Some(collection) => {
                    Some(backend.vector_search(&collection, &vector, &vec_opts).await)
                }
                None => None,
            };
            Ok((bm25, vectors, side_views))
        })
        .await?
    };
    let mut side_views_skipped: Option<String> = None;
    let side_view_results = match side_views {
        Some(Ok(hits)) => hits,
        Some(Err(e)) => {
            tracing::debug!(error = %e, "hybrid search: side-view leg skipped");
            side_views_skipped = Some(format!("skipped: {e}"));
            Vec::new()
        }
        None => Vec::new(),
    };

    // RRF fusion. The documents the legs returned are moved into `fused`,
    // never copied: `Candidate` cannot be cloned. Their stored vector is
    // dropped as they enter, unless the request keeps it.
    let mut fused: HashMap<String, (f64, Option<Candidate>)> = HashMap::new();
    let keep_vector = req.include_embedding;

    // A leg that weighs nothing adds no rows, not rows scored 0: a document
    // only it found stays out, and when every leg weighs nothing the answer
    // is empty. The BM25 leg counts by the evidence of its own result.
    let bm25_weight =
        applied_bm25_weight(req.bm25_weight, req.bm25_weight_mode, bm25.term_coverage);
    let bm25_hits = if bm25_weight > 0.0 {
        bm25.hits
    } else {
        Vec::new()
    };
    let mut bm25_ranks = LegRanks::new(req.parent_hits);
    for (position, hit) in bm25_hits.into_iter().enumerate() {
        let id = hit
            .document
            .get("_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            continue;
        }
        if let Some(rank) = bm25_ranks.rank(&id, position) {
            let rrf = bm25_weight / (req.rrf_k + rank as f64 + 1.0);
            let entry = fused.entry(id).or_insert((0.0, None));
            entry.0 += rrf;
            entry.1 = Some(Candidate::new(hit.document, keep_vector));
        }
    }

    // Keyed like the BM25 leg: an inline-embedded document resolves to its own
    // `_id`, so both legs of one document fuse into one row. A document the
    // text leg already returned keeps the text leg's document.
    let vec_results = if req.vector_weight > 0.0 {
        vec_results
    } else {
        Vec::new()
    };
    let mut vector_ranks = LegRanks::new(req.parent_hits);
    for (position, hit) in vec_results.into_iter().enumerate() {
        if let (Some(doc_id), document) =
            super::resolve_owned_hit(&*state.backend, hit.document).await?
        {
            let Some(rank) = vector_ranks.rank(&doc_id, position) else {
                continue;
            };
            let rrf = req.vector_weight / (req.rrf_k + rank as f64 + 1.0);
            let entry = fused.entry(doc_id).or_insert((0.0, None));
            entry.0 += rrf;
            if entry.1.is_none() {
                entry.1 = document.map(|document| Candidate::new(document, keep_vector));
            }
        }
    }

    // Side-view leg fuses into the SAME map keyed by its document_id: a
    // side-view row is written by the server and always points at its source,
    // so its RRF contribution lands on the parent document's entry and the
    // parent (never the synthetic Q&A row) is what surfaces.
    let side_view_results = if req.side_view_weight > 0.0 {
        side_view_results
    } else {
        Vec::new()
    };
    let mut side_view_ranks = LegRanks::new(req.parent_hits);
    for (position, hit) in side_view_results.iter().enumerate() {
        if let Some(doc_id) = hit.document.get("document_id").and_then(|v| v.as_str()) {
            let Some(rank) = side_view_ranks.rank(doc_id, position) else {
                continue;
            };
            let rrf = req.side_view_weight / (req.rrf_k + rank as f64 + 1.0);
            let entry = fused.entry(doc_id.to_string()).or_insert((0.0, None));
            entry.0 += rrf;
        }
    }

    let mut ranked: Vec<_> = fused.into_iter().collect();
    // Best fused score first; equal scores in document-id order, so the
    // answer does not depend on the map's iteration order.
    ranked.sort_by(|a, b| {
        cognigraph_core::scoring::score_descending(a.1.0, b.1.0).then_with(|| a.0.cmp(&b.0))
    });
    // The rows past `limit` are dropped here with their documents, uncopied.
    ranked.truncate(req.limit);
    // Each term is finite, but their sum can pass the largest double. Such a
    // score cannot be written as a number, so the request is refused before
    // anything is returned or cached. It sorts first, so the kept rows hold it.
    if let Some((doc_id, _)) = ranked.iter().find(|(_, (score, _))| !score.is_finite()) {
        return Err(super::invalid(format!(
            "the fused score of `{doc_id}` is not a finite number: lower \
             `bm25_weight`, `vector_weight` or `side_view_weight`, or raise `rrf_k`"
        )));
    }
    let mut results = Vec::with_capacity(ranked.len());
    for (doc_id, (score, candidate)) in ranked {
        // A document only the side-view leg found is read now.
        let document = match candidate {
            Some(candidate) => Some(candidate.0),
            // A failed read fails the search; a parent that is gone, or in a
            // collection the API does not expose, leaves the row without a
            // document.
            None => match doc_id.split_once('/') {
                Some((coll, key)) => match state.backend.get_document(coll, key).await {
                    Ok(document) => {
                        document.map(|document| Candidate::new(document, keep_vector).0)
                    }
                    Err(CogniGraphError::CollectionNotFound(_))
                    | Err(CogniGraphError::Forbidden(_)) => None,
                    Err(error) => return Err(error.into()),
                },
                None => None,
            },
        };
        let mut row = serde_json::Map::new();
        row.insert("document_id".into(), doc_id.into());
        row.insert("score".into(), score.into());
        row.insert("document".into(), document.unwrap_or_default());
        results.push(serde_json::Value::Object(row));
    }

    // A weak cache hit is advisory, never an answer by itself: it only
    // reorders the rows the fresh legs returned, and `score` stays their
    // fused value (see `reorder_by_cache`).
    if let Some((cache_hit, weight)) = assisted_cache.as_ref().filter(|(_, weight)| *weight > 0.0) {
        results =
            super::reorder_by_cache(results, &cache_hit.results, *weight, req.rrf_k, |_, row| {
                row["score"].as_f64().unwrap_or(0.0)
            });
    }

    let mut weighting = serde_json::Map::new();
    weighting.insert(APPLIED_FIELD.into(), bm25_weight.into());
    if let Some(coverage) = bm25.term_coverage {
        weighting.insert(COVERAGE_FIELD.into(), coverage.into());
    }

    // Store in cache. An answer whose side-view leg was skipped is partial:
    // a hit could not repeat its `side_views` warning, and the failure may
    // be temporary, so it is not stored and the next request runs afresh.
    if let (Some(c), Some(generation), None) = (cache, result_generation, &side_views_skipped) {
        let cache_hits: Vec<cognigraph_core::SearchHit> = results
            .iter()
            .map(|r| cognigraph_core::SearchHit {
                document: copy_row(r),
                score: r["score"].as_f64().unwrap_or(0.0),
                source: Some("hybrid".into()),
            })
            .collect();
        c.put_results_if_generation(
            generation,
            &cache_key,
            Some(query_vector),
            cache_hits,
            Some(serde_json::Value::Object(weighting.clone())),
        )
        .await;
    }

    let mut response = serde_json::json!({ "count": results.len() });
    response["results"] = serde_json::Value::Array(results);
    for (field, value) in weighting {
        response[field] = value;
    }
    if let Some(reason) = side_views_skipped {
        response["side_views"] = serde_json::json!(reason);
    }
    if let Some((cache_hit, weight)) = assisted_cache {
        response["cached"] = serde_json::json!("assisted");
        response["cache_similarity"] = serde_json::json!(cache_hit.similarity);
        response["cache_weight"] = serde_json::json!((weight * 1000.0).round() / 1000.0);
    }
    Ok(Json(response))
}

/// The response field with the weight the BM25 leg was fused with.
const APPLIED_FIELD: &str = "bm25_weight_applied";
/// The response field with the BM25 result's term coverage, when measured.
const COVERAGE_FIELD: &str = "bm25_term_coverage";

/// A document a leg returned, on its way to becoming a row. It is moved,
/// never cloned, so fusing the legs copies nothing.
struct Candidate(serde_json::Value);

impl Candidate {
    fn new(mut document: serde_json::Value, keep_vector: bool) -> Self {
        if !keep_vector {
            super::drop_embedding(&mut document);
        }
        Self(document)
    }
}

/// Every copy of a document this route makes: a returned row into the
/// result cache, or a row served out of a shared cache entry.
fn copy_row(row: &serde_json::Value) -> serde_json::Value {
    #[cfg(test)]
    ROW_COPIES.with(|copies| copies.set(copies.get() + 1));
    row.clone()
}

#[cfg(test)]
thread_local! {
    static ROW_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The copies `copy_row` made on this thread since the last call.
#[cfg(test)]
fn take_row_copies() -> usize {
    ROW_COPIES.with(|copies| copies.replace(0))
}

#[cfg(test)]
#[path = "hybrid_cache_tests.rs"]
mod cache_tests;

#[cfg(test)]
#[path = "hybrid_text_leg_tests.rs"]
mod text_leg_tests;

#[cfg(test)]
#[path = "hybrid_tie_tests.rs"]
mod tie_tests;

#[cfg(test)]
#[path = "hybrid_parent_hits_tests.rs"]
mod parent_hits_tests;

#[cfg(test)]
#[path = "hybrid_assist_tests.rs"]
mod assist_tests;

#[cfg(test)]
#[path = "hybrid_bm25_evidence_tests.rs"]
mod bm25_evidence_tests;

#[cfg(test)]
#[path = "hybrid_side_view_cache_tests.rs"]
mod side_view_cache_tests;

#[cfg(test)]
#[path = "hybrid_zero_weight_tests.rs"]
mod zero_weight_tests;

#[cfg(test)]
#[path = "hybrid_score_overflow_tests.rs"]
mod score_overflow_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use crate::system_collections::SIDE_VIEWS_COLLECTION;
    use cognigraph_cache::{CacheConfig, InMemoryCache, QueryCache};
    use cognigraph_core::{GraphBackend, SearchHit};
    use cognigraph_native::NativeBackend;
    use serde_json::json;

    struct FixedEmbedder;

    #[async_trait::async_trait]
    impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
        async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
            Ok(vec![vec![1.0, 0.0]; texts.len()])
        }
    }

    /// The hybrid vector leg over a system collection is refused.
    /// The text leg has an ordinary
    /// collection to search here, so the refusal is the vector leg's.
    #[tokio::test]
    async fn system_collections_answer_forbidden() {
        let backend = NativeBackend::new();
        backend
            .ensure_collection(
                &default_documents_collection(),
                cognigraph_core::CollectionType::Document,
            )
            .await
            .unwrap();
        let state = AppState::new(backend).with_embedder(FixedEmbedder);
        let err = hybrid_search(
            State(state),
            Json(HybridSearchRequest {
                query: "who is the admin".into(),
                documents_collection: default_documents_collection(),
                embeddings_collection: "_users".into(),
                search_fields: default_search_fields(),
                threshold: 0.0,
                limit: 5,
                rrf_k: default_rrf_k(),
                bm25_weight: 0.5,
                vector_weight: 0.5,
                include_side_views: false,
                side_views_collection: default_side_views_collection(),
                side_view_weight: 0.5,
                parent_hits: ParentHits::Sum,
                bm25_weight_mode: Bm25WeightMode::Evidence,
                include_embedding: false,
            }),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err.0, cognigraph_core::CogniGraphError::Forbidden(_)),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn weak_cache_hit_is_merged_with_fresh_hybrid_results() {
        let backend = NativeBackend::new();
        backend
            .create_document(
                "documents",
                json!({"_key": "cached", "title": "old", "content": "old result"}),
            )
            .await
            .unwrap();
        backend
            .create_document(
                "documents",
                json!({"_key": "fresh", "title": "new question", "content": "new question"}),
            )
            .await
            .unwrap();
        backend
            .create_document(
                "embeddings",
                json!({"_key": "fresh", "document_id": "documents/fresh", "embedding": [1.0, 0.0]}),
            )
            .await
            .unwrap();

        let cache = InMemoryCache::new(CacheConfig {
            enabled: true,
            ..Default::default()
        });
        let request = HybridSearchRequest {
            query: "new question".into(),
            documents_collection: "documents".into(),
            embeddings_collection: "embeddings".into(),
            search_fields: default_search_fields(),
            threshold: 0.0,
            limit: 10,
            rrf_k: default_rrf_k(),
            bm25_weight: 0.5,
            vector_weight: 0.5,
            include_side_views: false,
            side_views_collection: default_side_views_collection(),
            side_view_weight: 0.5,
            parent_hits: ParentHits::Sum,
            bm25_weight_mode: Bm25WeightMode::Evidence,
            include_embedding: false,
        };
        let mut old_key = request.cache_key().unwrap();
        old_key.normalized_query = normalize_query("old question");
        cache
            .put_results(
                &old_key,
                Some(vec![0.8, 0.6]),
                vec![
                    SearchHit {
                        document: json!({
                            "document_id": "documents/cached",
                            "score": 1.0,
                            "document": {"_id": "documents/cached"}
                        }),
                        score: 1.0,
                        source: Some("hybrid".into()),
                    },
                    SearchHit {
                        document: json!({"document_id": "documents/deleted", "score": 0.5}),
                        score: 0.5,
                        source: Some("hybrid".into()),
                    },
                ],
                None,
            )
            .await;

        let state = AppState::new(backend)
            .with_embedder(FixedEmbedder)
            .with_cache(cache);
        let response = hybrid_search(State(state.clone()), Json(request))
            .await
            .unwrap()
            .0;

        assert_eq!(response["cached"], "assisted", "{response}");
        assert!(
            response["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["document_id"] == "documents/fresh"),
            "fresh retrieval must run on a weak cache hit: {response}"
        );
        assert!(
            response["results"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["document_id"] != "documents/deleted"),
            "deleted cached-only documents must not re-enter results: {response}"
        );

        let repeat = hybrid_search(
            State(state),
            Json(HybridSearchRequest {
                query: "new question".into(),
                documents_collection: "documents".into(),
                embeddings_collection: "embeddings".into(),
                search_fields: default_search_fields(),
                threshold: 0.0,
                limit: 10,
                rrf_k: default_rrf_k(),
                bm25_weight: 0.5,
                vector_weight: 0.5,
                include_side_views: false,
                side_views_collection: default_side_views_collection(),
                side_view_weight: 0.5,
                parent_hits: ParentHits::Sum,
                bm25_weight_mode: Bm25WeightMode::Evidence,
                include_embedding: false,
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(repeat["cached"], true, "{repeat}");
        assert!(
            repeat["results"][0].get("document_id").is_some(),
            "{repeat}"
        );
    }

    #[tokio::test]
    async fn below_floor_match_is_pure_fresh_not_assisted() {
        let backend = NativeBackend::new();
        backend
            .create_document(
                "documents",
                json!({"_key": "fresh", "title": "new question", "content": "new question"}),
            )
            .await
            .unwrap();
        backend
            .create_document(
                "embeddings",
                json!({"_key": "fresh", "document_id": "documents/fresh", "embedding": [1.0, 0.0]}),
            )
            .await
            .unwrap();
        let request = HybridSearchRequest {
            query: "new question".into(),
            documents_collection: "documents".into(),
            embeddings_collection: "embeddings".into(),
            search_fields: default_search_fields(),
            threshold: 0.0,
            limit: 10,
            rrf_k: default_rrf_k(),
            bm25_weight: 0.5,
            vector_weight: 0.5,
            include_side_views: false,
            side_views_collection: default_side_views_collection(),
            side_view_weight: 0.5,
            parent_hits: ParentHits::Sum,
            bm25_weight_mode: Bm25WeightMode::Evidence,
            include_embedding: false,
        };
        let mut old_key = request.cache_key().unwrap();
        old_key.normalized_query = normalize_query("old question");
        let cache = InMemoryCache::new(CacheConfig {
            enabled: true,
            similarity_floor: 0.8,
            ..Default::default()
        });
        cache
            .put_results(
                &old_key,
                Some(vec![0.7, 0.714]),
                vec![SearchHit {
                    document: json!({"document_id": "documents/old"}),
                    score: 1.0,
                    source: Some("hybrid".into()),
                }],
                None,
            )
            .await;
        let state = AppState::new(backend)
            .with_embedder(FixedEmbedder)
            .with_cache(cache);

        let response = hybrid_search(State(state.clone()), Json(request))
            .await
            .unwrap()
            .0;
        assert!(response.get("cached").is_none(), "{response}");
        assert!(
            response["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["document_id"] == "documents/fresh"),
            "{response}"
        );
        let stats = state.cache.as_deref().unwrap().stats_snapshot();
        assert_eq!(stats.hits_assisted, 0);
        assert_eq!(stats.misses, 1);
    }

    #[tokio::test]
    async fn side_view_hits_boost_their_parent_document() {
        // A side-view row carries a `document_id` pointer to its source. When
        // the query matches the generated question, the side-view leg surfaces
        // the PARENT document (not the synthetic Q&A row), and only when opted
        // in. The parent's own text is orthogonal to the query, so nothing but
        // the side-view leg can surface it.
        let backend = NativeBackend::new();
        backend
            .create_document(
                "documents",
                json!({"_key": "p1", "title": "unrelated", "content": "unrelated prose"}),
            )
            .await
            .unwrap();
        // The primary vector leg needs its collection to exist; keep its one
        // row orthogonal to the query so it contributes nothing.
        backend
            .create_document(
                "embeddings",
                json!({"_key": "e0", "document_id": "documents/other", "embedding": [0.0, 1.0]}),
            )
            .await
            .unwrap();
        // The side-view: question embedding (FixedEmbedder → [1,0]) matches the
        // query vector, pointer back to documents/p1. Written through the raw
        // handle, as the generation job would.
        backend
            .create_document(
                SIDE_VIEWS_COLLECTION,
                json!({
                    "_key": "sv1",
                    "document_id": "documents/p1",
                    "kind": "side_view",
                    "question": "what is the special topic",
                    "answer": "the special topic",
                    "embedding": [1.0, 0.0],
                }),
            )
            .await
            .unwrap();
        let state = AppState::new(backend).with_embedder(FixedEmbedder);

        let make_request = |include_side_views: bool| HybridSearchRequest {
            query: "special topic".into(),
            documents_collection: "documents".into(),
            embeddings_collection: "embeddings".into(),
            search_fields: default_search_fields(),
            threshold: 0.0,
            limit: 10,
            rrf_k: default_rrf_k(),
            bm25_weight: 0.5,
            vector_weight: 0.5,
            include_side_views,
            side_views_collection: default_side_views_collection(),
            side_view_weight: 0.5,
            parent_hits: ParentHits::Sum,
            bm25_weight_mode: Bm25WeightMode::Evidence,
            include_embedding: false,
        };

        // Opted out: the parent is never surfaced (its text does not match).
        let without = hybrid_search(State(state.clone()), Json(make_request(false)))
            .await
            .unwrap()
            .0;
        assert!(
            without["results"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["document_id"] != "documents/p1"),
            "without side-views the parent must not surface: {without}"
        );

        // Opted in: the side-view match boosts its PARENT document.
        let with = hybrid_search(State(state), Json(make_request(true)))
            .await
            .unwrap()
            .0;
        let parent = with["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["document_id"] == "documents/p1");
        assert!(
            parent.is_some(),
            "side-view must surface its parent: {with}"
        );
        assert_eq!(
            parent.unwrap()["document"]["_key"],
            json!("p1"),
            "the parent document is returned, not the synthetic Q&A row: {with}"
        );
    }
}

#[cfg(test)]
#[path = "hybrid_copy_tests.rs"]
mod copy_tests;
