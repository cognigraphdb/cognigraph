//! Fusion adds finite terms, and their sum can still exceed the largest
//! double. A score that is not a finite number cannot be written as one, so
//! such a request is refused with a validation error, nothing is cached and
//! a repeat is refused again. Large finite scores are answered and cached as
//! usual.

use super::*;
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

struct Embedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Embedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// `docs/one` holds "needle" and its own vector, so both legs find it.
/// `docs/parent` is found by the vector leg through two chunk rows.
async fn state() -> AppState {
    let backend = NativeBackend::new();
    backend
        .create_document(
            "docs",
            json!({"_key": "one", "content": "needle", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    backend
        .create_document("docs", json!({"_key": "parent", "content": "other"}))
        .await
        .unwrap();
    for key in ["c1", "c2"] {
        backend
            .create_document(
                "chunks",
                json!({"_key": key, "document_id": "docs/parent", "embedding": [1.0, 0.0]}),
            )
            .await
            .unwrap();
    }
    AppState::new(backend)
        .with_embedder(Embedder)
        .with_cache(InMemoryCache::new(CacheConfig {
            enabled: true,
            ..Default::default()
        }))
}

async fn search(state: &AppState, request: Value) -> Result<Value, AppError> {
    let mut wire = json!({"query": "needle", "bm25_weight_mode": "fixed", "threshold": 0.5});
    wire.as_object_mut()
        .unwrap()
        .extend(request.as_object().unwrap().clone());
    hybrid_search(
        State(state.clone()),
        Json(serde_json::from_value(wire).unwrap()),
    )
    .await
    .map(|response| response.0)
}

async fn cached_entries(state: &AppState) -> usize {
    state.cache.as_ref().unwrap().entry_count().await
}

async fn refused_twice(state: &AppState, request: Value, what: &str) {
    for attempt in ["fresh", "repeat"] {
        match search(state, request.clone()).await {
            Err(AppError(CogniGraphError::ValidationError(message))) => {
                assert!(message.contains("finite"), "{what}, {attempt}: {message}");
            }
            Err(other) => panic!("{what}, {attempt}: expected a validation error, got {other:?}"),
            Ok(body) => panic!("{what}, {attempt}: answered {body}"),
        }
        assert_eq!(cached_entries(state).await, 0, "{what}, {attempt}: cached");
    }
}

#[tokio::test]
async fn two_matching_legs_that_overflow_are_refused_and_not_cached() {
    let state = state().await;
    refused_twice(
        &state,
        json!({"documents_collection": "docs", "embeddings_collection": "docs",
               "bm25_weight": 1e308, "vector_weight": 1e308, "rrf_k": 0.01}),
        "both legs",
    )
    .await;
}

#[tokio::test]
async fn repeated_parent_contributions_that_overflow_are_refused_and_not_cached() {
    let state = state().await;
    refused_twice(
        &state,
        json!({"documents_collection": "docs", "embeddings_collection": "chunks",
               "parent_hits": "sum", "bm25_weight": 0.0, "vector_weight": 1.5e308,
               "rrf_k": 0.01}),
        "summed chunk rows",
    )
    .await;
}

#[tokio::test]
async fn large_finite_scores_are_answered_and_cached() {
    let state = state().await;
    let request = json!({"documents_collection": "docs", "embeddings_collection": "docs",
                         "bm25_weight": 1e307, "vector_weight": 1e307, "rrf_k": 0.01});
    let fresh = search(&state, request.clone()).await.unwrap();
    let score = fresh["results"][0]["score"]
        .as_f64()
        .expect("a numeric score");
    assert!(score.is_finite() && score > 1e307, "{fresh}");
    assert_eq!(cached_entries(&state).await, 1);

    let repeat = search(&state, request).await.unwrap();
    assert_eq!(repeat["cached"], true, "{repeat}");
    assert_eq!(repeat["results"][0]["score"].as_f64(), Some(score));

    // The same chunk rows summed below the limit are answered too.
    let summed = search(
        &state,
        json!({"documents_collection": "docs", "embeddings_collection": "chunks",
               "parent_hits": "sum", "bm25_weight": 0.0, "vector_weight": 1e308,
               "rrf_k": 0.01}),
    )
    .await
    .unwrap();
    let score = summed["results"][0]["score"]
        .as_f64()
        .expect("a numeric score");
    assert!(score.is_finite() && score > 1e308, "{summed}");
}
