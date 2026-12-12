//! A hybrid answer whose side-view leg was skipped is partial: it says so
//! in `side_views`, and it is never stored, so no cache hit can serve it
//! without the warning and a side-view outage that clears is not replayed.

use std::sync::Arc;

use super::*;
use crate::test_faults::FaultyBackend;
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

/// "needle" embeds as `[1, 0]`, "related" as `[0.8, 0.6]` (cosine 0.8, an
/// assisted hit under the default thresholds).
struct Embedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Embedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(texts
            .iter()
            .map(|text| match *text {
                "related" => vec![0.8, 0.6],
                _ => vec![1.0, 0.0],
            })
            .collect())
    }
}

/// `docs/t` matches the text, `docs/v` is found by the vector leg and
/// `docs/s` only by the side-view leg (collection `sv`) when it is given.
async fn state(with_side_views: bool) -> (AppState, Arc<FaultyBackend>) {
    let native = NativeBackend::new();
    for doc in [
        json!({"_key": "t", "content": "needle"}),
        json!({"_key": "v", "content": "other"}),
        json!({"_key": "s", "content": "other"}),
    ] {
        native.create_document("docs", doc).await.unwrap();
    }
    native
        .create_document(
            "emb",
            json!({"_key": "e", "document_id": "docs/v", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    if with_side_views {
        native
            .create_document(
                "sv",
                json!({"_key": "q", "document_id": "docs/s", "embedding": [1.0, 0.0]}),
            )
            .await
            .unwrap();
    }
    let backend = Arc::new(FaultyBackend::new(native));
    let state = AppState::new_shared(backend.clone())
        .with_embedder(Embedder)
        .with_cache(InMemoryCache::new(CacheConfig {
            enabled: true,
            ..Default::default()
        }));
    (state, backend)
}

async fn search(state: &AppState, query: &str) -> Value {
    let req = serde_json::from_value(json!({
        "query": query, "documents_collection": "docs",
        "embeddings_collection": "emb", "include_side_views": true,
        "side_views_collection": "sv",
    }))
    .unwrap();
    hybrid_search(State(state.clone()), Json(req))
        .await
        .unwrap()
        .0
}

fn skipped(response: &Value) -> bool {
    response["side_views"]
        .as_str()
        .is_some_and(|note| note.starts_with("skipped: "))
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

#[tokio::test]
async fn a_missing_side_view_collection_is_reported_on_every_repeat() {
    let (state, _) = state(false).await;
    for attempt in 0..2 {
        let response = search(&state, "needle").await;
        assert!(skipped(&response), "attempt {attempt}: {response}");
        assert_ne!(response.get("cached"), Some(&json!(true)), "{response}");
        assert_eq!(ids(&response), ["docs/t", "docs/v"]);
    }
    assert_eq!(state.cache.as_deref().unwrap().entry_count().await, 0);
}

#[tokio::test]
async fn a_side_view_outage_that_clears_is_not_replayed() {
    let (state, backend) = state(true).await;
    backend.fail_vector_searches("sv");
    let degraded = search(&state, "needle").await;
    assert!(skipped(&degraded), "{degraded}");
    assert_eq!(ids(&degraded), ["docs/t", "docs/v"]);

    backend.restore_vector_searches("sv");
    let recovered = search(&state, "needle").await;
    assert!(recovered.get("side_views").is_none(), "{recovered}");
    assert!(recovered.get("cached").is_none(), "{recovered}");
    assert_eq!(ids(&recovered), ["docs/s", "docs/t", "docs/v"]);

    // The complete answer is the one stored.
    let repeat = search(&state, "needle").await;
    assert_eq!(repeat["cached"], true, "{repeat}");
    assert_eq!(ids(&repeat), ids(&recovered));
}

#[tokio::test]
async fn an_assisted_answer_with_a_skipped_leg_warns_and_is_not_stored() {
    let (state, backend) = state(true).await;
    let complete = search(&state, "needle").await;
    assert_eq!(ids(&complete), ["docs/s", "docs/t", "docs/v"]);

    backend.fail_vector_searches("sv");
    let assisted = search(&state, "related").await;
    assert_eq!(assisted["cached"], "assisted", "{assisted}");
    assert!(skipped(&assisted), "{assisted}");
    // The cache reorders fresh rows only; the side-view parent is absent.
    assert_eq!(ids(&assisted), ["docs/v"]);

    backend.restore_vector_searches("sv");
    let again = search(&state, "related").await;
    assert_eq!(again["cached"], "assisted", "{again}");
    assert!(again.get("side_views").is_none(), "{again}");
    assert_eq!(ids(&again), ["docs/s", "docs/v"]);
}
