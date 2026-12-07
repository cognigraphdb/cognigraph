//! A search row is never built from a failed read: when the store cannot
//! return the document a hit points at, the search fails instead of answering
//! with the wrong document or `document: null` under status 200. A pointer
//! into a collection that does not exist is still ordinary application data.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::hybrid::HybridSearchRequest;
use super::semantic::SemanticSearchRequest;
use super::*;
use crate::test_faults::FaultyBackend;

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// A chunk pointing at its source, a note pointing into a collection that
/// does not exist, and a side view pointing at a document that only the
/// side-view leg finds.
async fn store() -> Arc<FaultyBackend> {
    let backend = NativeBackend::new();
    for (collection, doc) in [
        ("docs", json!({"_key": "src", "content": "the source"})),
        (
            "chunks",
            json!({"_key": "c1", "document_id": "docs/src", "embedding": [1.0, 0.0]}),
        ),
        (
            "notes",
            json!({"_key": "n1", "document_id": "nowhere/x", "embedding": [1.0, 0.0]}),
        ),
        (
            "documents",
            json!({"_key": "p1", "content": "unrelated prose", "embedding": [0.0, 1.0]}),
        ),
        (
            "embeddings",
            json!({"_key": "e0", "document_id": "documents/other", "embedding": [0.0, 1.0]}),
        ),
        (
            crate::system_collections::SIDE_VIEWS_COLLECTION,
            json!({"_key": "sv1", "document_id": "documents/p1", "embedding": [1.0, 0.0]}),
        ),
    ] {
        backend.create_document(collection, doc).await.unwrap();
    }
    Arc::new(FaultyBackend::new(backend))
}

fn state(backend: &Arc<FaultyBackend>) -> AppState {
    AppState::new_shared(backend.clone()).with_embedder(FixedEmbedder)
}

fn is_outage(error: &CogniGraphError) -> bool {
    matches!(error, CogniGraphError::ConnectionError(message) if message.contains("outage"))
}

fn semantic(collection: &str) -> SemanticSearchRequest {
    serde_json::from_value(json!({"query": "q", "collection": collection, "threshold": 0.5}))
        .unwrap()
}

fn hybrid(wire: Value) -> HybridSearchRequest {
    serde_json::from_value(wire).unwrap()
}

#[tokio::test]
async fn a_pointer_whose_read_fails_is_an_error_not_the_hit_itself() {
    let backend = store().await;
    backend.fail_gets("docs");
    let hit = json!({"_id": "chunks/c1", "document_id": "docs/src"});
    let borrowed = resolve_hit(&*backend, &hit).await.unwrap_err();
    assert!(is_outage(&borrowed), "{borrowed:?}");
    let owned = resolve_owned_hit(&*backend, hit).await.unwrap_err();
    assert!(is_outage(&owned), "{owned:?}");
}

#[tokio::test]
async fn a_pointer_into_a_missing_collection_is_the_hit_itself() {
    let backend = store().await;
    let hit = json!({"_id": "notes/n1", "document_id": "nowhere/x"});
    let expected = (Some("notes/n1".to_string()), Some(hit.clone()));
    assert_eq!(resolve_hit(&*backend, &hit).await.unwrap(), expected);
    assert_eq!(resolve_owned_hit(&*backend, hit).await.unwrap(), expected);
}

#[tokio::test]
async fn semantic_search_fails_when_a_pointed_source_cannot_be_read() {
    let backend = store().await;
    let ok = semantic_search(State(state(&backend)), Json(semantic("chunks")))
        .await
        .unwrap()
        .0;
    assert_eq!(ok["results"][0]["document_id"], "docs/src", "{ok}");
    backend.fail_gets("docs");
    let error = semantic_search(State(state(&backend)), Json(semantic("chunks")))
        .await
        .unwrap_err();
    assert!(is_outage(&error.0), "{error:?}");
}

#[tokio::test]
async fn hybrid_search_fails_when_a_pointed_source_cannot_be_read() {
    let backend = store().await;
    let request = || {
        hybrid(json!({
            "query": "q", "documents_collection": "docs", "embeddings_collection": "chunks",
            "threshold": 0.5, "limit": 10,
        }))
    };
    let ok = hybrid_search(State(state(&backend)), Json(request()))
        .await
        .unwrap()
        .0;
    assert_eq!(ok["results"][0]["document_id"], "docs/src", "{ok}");
    backend.fail_gets("docs");
    let error = hybrid_search(State(state(&backend)), Json(request()))
        .await
        .unwrap_err();
    assert!(is_outage(&error.0), "{error:?}");
}

#[tokio::test]
async fn hybrid_search_fails_when_a_side_view_parent_cannot_be_read() {
    let backend = store().await;
    let request = || {
        hybrid(json!({
            "query": "special topic", "documents_collection": "documents",
            "embeddings_collection": "embeddings", "threshold": 0.5,
            "include_side_views": true, "limit": 10,
        }))
    };
    let ok = hybrid_search(State(state(&backend)), Json(request()))
        .await
        .unwrap()
        .0;
    assert!(
        ok["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["document"]["_key"] == "p1"),
        "{ok}"
    );
    backend.fail_gets("documents");
    let error = hybrid_search(State(state(&backend)), Json(request()))
        .await
        .unwrap_err();
    assert!(is_outage(&error.0), "{error:?}");
}

/// The API refuses reads of system-reserved collections. A `document_id`
/// naming one is ordinary data: the hit is returned as itself, and no stored
/// value can make a search fail this way.
#[tokio::test]
async fn a_pointer_into_a_reserved_collection_is_the_hit_itself() {
    let backend = store().await;
    backend
        .inner
        .create_document(
            "reserved",
            json!({"_key": "r1", "document_id": "_users/admin", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    let response = semantic_search(State(state(&backend)), Json(semantic("reserved")))
        .await
        .unwrap()
        .0;
    assert_eq!(
        response["results"][0]["document_id"], "reserved/r1",
        "{response}"
    );
    assert_eq!(
        response["results"][0]["document"]["_key"], "r1",
        "{response}"
    );
}

/// A side view pointing into a reserved collection leaves its row without a
/// document, as a parent that is gone does; the search still answers.
#[tokio::test]
async fn a_side_view_parent_in_a_reserved_collection_is_no_document() {
    let backend = store().await;
    backend
        .inner
        .create_document(
            crate::system_collections::SIDE_VIEWS_COLLECTION,
            json!({"_key": "sv2", "document_id": "_users/admin", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    let request = hybrid(json!({
        "query": "special topic", "documents_collection": "documents",
        "embeddings_collection": "embeddings", "threshold": 0.5,
        "include_side_views": true, "limit": 10,
    }));
    let response = hybrid_search(State(state(&backend)), Json(request))
        .await
        .unwrap()
        .0;
    let row = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["document_id"] == "_users/admin")
        .unwrap_or_else(|| panic!("the side view's row is kept: {response}"));
    assert!(row["document"].is_null(), "{row}");
}
