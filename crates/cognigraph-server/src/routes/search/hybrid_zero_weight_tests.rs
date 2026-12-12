//! A leg whose weight is 0 adds no rows, whichever leg it is: a document
//! found only by such a leg is not in the answer, a document another leg
//! also found keeps only that leg's score, and when every leg weighs 0 the
//! answer is empty. Cached repeats agree with the fresh answer.

use super::*;
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

struct Embedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Embedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// `docs/t` is found only by text, `docs/v` only by its chunk's vector,
/// `docs/s` only by a side view, and `docs/both` by text and vector.
async fn state() -> AppState {
    let backend = NativeBackend::new();
    for doc in [
        json!({"_key": "t", "content": "needle"}),
        json!({"_key": "v", "content": "other"}),
        json!({"_key": "s", "content": "other"}),
        json!({"_key": "both", "content": "needle haystack"}),
    ] {
        backend.create_document("docs", doc).await.unwrap();
    }
    for (collection, key, parent) in [
        ("emb", "ev", "docs/v"),
        ("emb", "eb", "docs/both"),
        ("sv", "q", "docs/s"),
    ] {
        backend
            .create_document(
                collection,
                json!({"_key": key, "document_id": parent, "embedding": [1.0, 0.0]}),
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

async fn search(state: &AppState, weights: Value) -> Value {
    let mut wire = json!({
        "query": "needle", "documents_collection": "docs",
        "embeddings_collection": "emb", "side_views_collection": "sv",
        "include_side_views": true, "bm25_weight_mode": "fixed",
    });
    wire.as_object_mut()
        .unwrap()
        .extend(weights.as_object().unwrap().clone());
    let req = serde_json::from_value(wire).unwrap();
    hybrid_search(State(state.clone()), Json(req))
        .await
        .unwrap()
        .0
}

fn ids(response: &Value) -> Vec<String> {
    let mut ids: Vec<_> = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["document_id"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

/// Asks twice: fresh, then the cached repeat, which must agree.
async fn both(state: &AppState, weights: Value) -> Value {
    let fresh = search(state, weights.clone()).await;
    assert!(fresh.get("cached").is_none(), "{fresh}");
    let cached = search(state, weights).await;
    assert_eq!(cached["cached"], true, "{cached}");
    assert_eq!(cached["results"], fresh["results"]);
    fresh
}

#[tokio::test]
async fn a_zero_vector_weight_adds_no_vector_only_document() {
    let state = state().await;
    let answer = both(
        &state,
        json!({"vector_weight": 0.0, "side_view_weight": 0.0}),
    )
    .await;
    assert_eq!(ids(&answer), ["docs/both", "docs/t"]);
}

#[tokio::test]
async fn a_zero_side_view_weight_adds_no_side_view_only_document() {
    let state = state().await;
    let answer = both(&state, json!({"side_view_weight": 0.0})).await;
    assert_eq!(ids(&answer), ["docs/both", "docs/t", "docs/v"]);
}

#[tokio::test]
async fn only_the_weighted_leg_answers_when_the_main_legs_weigh_nothing() {
    let state = state().await;
    let answer = both(&state, json!({"bm25_weight": 0.0, "vector_weight": 0.0})).await;
    assert_eq!(ids(&answer), ["docs/s"]);
}

#[tokio::test]
async fn every_leg_at_zero_answers_nothing() {
    let state = state().await;
    let answer = both(
        &state,
        json!({"bm25_weight": 0.0, "vector_weight": 0.0, "side_view_weight": 0.0}),
    )
    .await;
    assert_eq!(answer["count"], 0, "{answer}");
    assert_eq!(answer["results"], json!([]));
}

/// A document two legs found keeps the score of the weighted one alone.
#[tokio::test]
async fn a_shared_document_scores_only_its_weighted_legs() {
    let state = state().await;
    let text_only = search(
        &state,
        json!({"vector_weight": 0.0, "side_view_weight": 0.0}),
    )
    .await;
    let with_vector_at_zero = search(
        &state,
        json!({"vector_weight": 0.0, "side_view_weight": 0.0, "limit": 5}),
    )
    .await;
    let score = |answer: &Value| {
        answer["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["document_id"] == "docs/both")
            .map(|row| row["score"].as_f64().unwrap())
            .unwrap()
    };
    let bm25_only = search(
        &state,
        json!({"vector_weight": 0.0, "include_side_views": false}),
    )
    .await;
    assert_eq!(score(&text_only), score(&bm25_only));
    assert_eq!(score(&with_vector_at_zero), score(&bm25_only));
}
