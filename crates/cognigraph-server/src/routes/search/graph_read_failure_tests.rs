//! Graph-augmented search never answers from a failed read: a seed whose
//! source cannot be read, or rank hints that cannot be listed or parsed, fail
//! the request. A `neurons` collection that does not exist yet means no hints.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use cognigraph_core::CogniGraphError;
#[cfg(feature = "enterprise")]
use cognigraph_core::GraphBackend;
#[cfg(feature = "enterprise")]
use serde_json::json;

use super::tests::{FixedEmbedder, request, seeded_backend};
use super::*;
use crate::test_faults::FaultyBackend;

async fn store() -> Arc<FaultyBackend> {
    Arc::new(FaultyBackend::new(seeded_backend().await))
}

async fn search(backend: &Arc<FaultyBackend>) -> Result<serde_json::Value, AppError> {
    let state = AppState::new_shared(backend.clone()).with_embedder(FixedEmbedder);
    graph_augmented_search(State(state), Json(request()))
        .await
        .map(|response| response.0)
}

#[tokio::test]
async fn a_seed_whose_source_cannot_be_read_fails_the_search() {
    let backend = store().await;
    let ok = search(&backend).await.unwrap();
    assert_eq!(ok["results"][0]["document_id"], "entities/a", "{ok}");
    backend.fail_gets("entities");
    let error = search(&backend).await.unwrap_err();
    assert!(
        matches!(&error.0, CogniGraphError::ConnectionError(_)),
        "{error:?}"
    );
}

#[cfg(feature = "enterprise")]
#[tokio::test]
async fn rank_hints_that_cannot_be_read_fail_the_search() {
    let backend = store().await;
    // No `neurons` collection yet: no hints, and the search answers.
    search(&backend).await.unwrap();
    backend
        .inner
        .create_document(
            "neurons",
            json!({
                "_key": "boost", "id": "boost", "type": "relation_rank_hint",
                "status": "accepted", "confidence": 0.9, "evidence": ["trace review"],
                "relation": "MENTIONS", "boost": 200.0,
            }),
        )
        .await
        .unwrap();
    search(&backend).await.unwrap();
    backend.fail_lists("neurons");
    let error = search(&backend).await.unwrap_err();
    assert!(
        matches!(&error.0, CogniGraphError::ConnectionError(_)),
        "{error:?}"
    );
}

#[cfg(feature = "enterprise")]
#[tokio::test]
async fn an_unreadable_rank_hint_fails_the_search() {
    let backend = store().await;
    backend
        .inner
        .create_document(
            "neurons",
            json!({
                "_key": "broken", "id": "broken", "type": "relation_rank_hint",
                "status": "accepted", "confidence": "high",
            }),
        )
        .await
        .unwrap();
    let error = search(&backend).await.unwrap_err();
    assert!(
        matches!(&error.0, CogniGraphError::UnreadableRecord(message) if message.contains("broken")),
        "{error:?}"
    );
}
