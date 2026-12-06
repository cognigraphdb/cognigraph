//! How often hybrid search copies a document. Candidates from both legs are
//! moved through fusion, never copied; the rows outside `limit` are dropped
//! uncopied; each returned row is copied once, into the result cache, and a
//! strong cache hit copies each served row once out of the shared entry.
//! The stored vector is gone before that copy unless the request keeps it.

use super::*;
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// Twelve documents that both legs match: their text holds the query word
/// and their inline vector equals the query vector.
async fn backend() -> NativeBackend {
    let backend = NativeBackend::new();
    for i in 0..12 {
        backend
            .create_document(
                "docs",
                json!({"_key": format!("d{i:02}"), "content": format!("needle {i}"), "embedding": [1.0, 0.0]}),
            )
            .await
            .unwrap();
    }
    backend
}

fn request(include_embedding: bool) -> HybridSearchRequest {
    serde_json::from_value(json!({
        "query": "needle", "documents_collection": "docs", "embeddings_collection": "docs",
        "search_fields": ["content"], "threshold": 0.0, "limit": 3,
        "include_embedding": include_embedding,
    }))
    .unwrap()
}

fn rows(response: &Value) -> &Vec<Value> {
    response["results"].as_array().unwrap()
}

#[tokio::test]
async fn each_returned_row_is_copied_once_into_the_cache_and_candidates_never() {
    let state = AppState::new(backend().await)
        .with_embedder(FixedEmbedder)
        .with_cache(InMemoryCache::new(CacheConfig {
            enabled: true,
            ..Default::default()
        }));
    take_row_copies();
    let fresh = hybrid_search(State(state.clone()), Json(request(false)))
        .await
        .unwrap()
        .0;
    assert_eq!(rows(&fresh).len(), 3, "{fresh}");
    assert_eq!(
        take_row_copies(),
        3,
        "one copy per returned row, none for the other 15 candidates"
    );
    for row in rows(&fresh) {
        assert!(row["document"]["_key"].is_string(), "{row}");
        assert!(row["document"].get("embedding").is_none(), "{row}");
    }
    let stored = state
        .cache
        .as_deref()
        .unwrap()
        .get_results(&request(false).cache_key().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(stored.results.len(), 3);
    for hit in stored.results.iter() {
        assert!(
            hit.document["document"].get("embedding").is_none(),
            "{:?}",
            hit.document
        );
    }

    let served = hybrid_search(State(state), Json(request(false)))
        .await
        .unwrap()
        .0;
    assert_eq!(served["cached"], true, "{served}");
    assert_eq!(
        take_row_copies(),
        3,
        "one copy per row served from the shared entry"
    );
    assert_eq!(rows(&served), rows(&fresh));
}

#[tokio::test]
async fn without_a_cache_no_document_is_copied() {
    let state = AppState::new(backend().await).with_embedder(FixedEmbedder);
    take_row_copies();
    let response = hybrid_search(State(state), Json(request(false)))
        .await
        .unwrap()
        .0;
    assert_eq!(rows(&response).len(), 3, "{response}");
    assert_eq!(take_row_copies(), 0);
}

#[tokio::test]
async fn a_request_that_keeps_the_vector_gets_it_in_rows_and_cache() {
    let state = AppState::new(backend().await)
        .with_embedder(FixedEmbedder)
        .with_cache(InMemoryCache::new(CacheConfig {
            enabled: true,
            ..Default::default()
        }));
    let response = hybrid_search(State(state.clone()), Json(request(true)))
        .await
        .unwrap()
        .0;
    for row in rows(&response) {
        assert_eq!(row["document"]["embedding"], json!([1.0, 0.0]), "{row}");
    }
    let stored = state
        .cache
        .as_deref()
        .unwrap()
        .get_results(&request(true).cache_key().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(
        stored.results[0].document["document"]["embedding"],
        json!([1.0, 0.0])
    );
}

/// A document that only the side-view leg found is read after fusion; its
/// stored vector goes too.
#[tokio::test]
async fn a_document_only_a_side_view_found_comes_without_its_vector() {
    let backend = NativeBackend::new();
    backend
        .create_document(
            "documents",
            json!({"_key": "p1", "content": "unrelated prose", "embedding": [0.0, 1.0]}),
        )
        .await
        .unwrap();
    backend
        .create_document(
            "embeddings",
            json!({"_key": "e0", "document_id": "documents/other", "embedding": [0.0, 1.0]}),
        )
        .await
        .unwrap();
    backend
        .create_document(
            crate::system_collections::SIDE_VIEWS_COLLECTION,
            json!({"_key": "sv1", "document_id": "documents/p1", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    let state = AppState::new(backend).with_embedder(FixedEmbedder);
    let request: HybridSearchRequest = serde_json::from_value(json!({
        "query": "special topic", "documents_collection": "documents",
        "embeddings_collection": "embeddings", "threshold": 0.5,
        "include_side_views": true, "limit": 10,
    }))
    .unwrap();
    let response = hybrid_search(State(state), Json(request)).await.unwrap().0;
    let parent = rows(&response)
        .iter()
        .find(|row| row["document_id"] == "documents/p1")
        .unwrap_or_else(|| panic!("the side view surfaces its parent: {response}"));
    assert_eq!(parent["document"]["_key"], "p1", "{parent}");
    assert!(parent["document"].get("embedding").is_none(), "{parent}");
}
