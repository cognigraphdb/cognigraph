//! A hybrid search whose text leg fails is a failed request. It used
//! to answer 200 with vector-only results and a `bm25: "skipped: …"` note,
//! and stored that degraded answer in the result cache.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::{
    CogniGraphError, CollectionType, Direction, DocumentId, GraphBackend, IndexDef, QueryLanguage,
    Result, SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::*;
use crate::state::AppState;

struct FixedEmbedder;

#[async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// Native storage whose text search fails while `down` is set. Everything a
/// hybrid search reads goes to the real backend.
struct TextOutage {
    inner: NativeBackend,
    down: Arc<AtomicBool>,
}

#[async_trait]
impl GraphBackend for TextOutage {
    fn backend_name(&self) -> &str {
        "text-outage-test"
    }
    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Cgql
    }
    async fn text_search(
        &self,
        collection: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        if self.down.load(Ordering::SeqCst) {
            return Err(CogniGraphError::BackendError(
                "text index: synthetic failure".into(),
            ));
        }
        self.inner
            .text_search(collection, query, fields, limit)
            .await
    }
    async fn vector_search(
        &self,
        collection: &str,
        vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.inner.vector_search(collection, vector, opts).await
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.inner.get_document(collection, key).await
    }
    async fn create_document(&self, _: &str, _: Value) -> Result<DocumentId> {
        unimplemented!()
    }
    async fn update_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        unimplemented!()
    }
    async fn replace_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        unimplemented!()
    }
    async fn delete_document(&self, _: &str, _: &str) -> Result<bool> {
        unimplemented!()
    }
    async fn list_documents(
        &self,
        _: &str,
        _: Option<usize>,
        _: Option<usize>,
    ) -> Result<Vec<Value>> {
        unimplemented!()
    }
    async fn create_edge(&self, _: &str, _: Value) -> Result<DocumentId> {
        unimplemented!()
    }
    async fn upsert_edge(&self, _: &str, _: &str, _: &str, _: &str, _: Value) -> Result<Value> {
        unimplemented!()
    }
    async fn get_edges(&self, _: &str, _: &str, _: Direction) -> Result<Vec<Value>> {
        unimplemented!()
    }
    async fn traverse(&self, _: &str, _: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        unimplemented!()
    }
    async fn query(&self, _: &str, _: HashMap<String, Value>) -> Result<Vec<Value>> {
        unimplemented!()
    }
    async fn ensure_collection(&self, _: &str, _: CollectionType) -> Result<()> {
        unimplemented!()
    }
    async fn ensure_index(&self, _: &str, _: &IndexDef) -> Result<()> {
        unimplemented!()
    }
    async fn drop_collection(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
}

fn request(overrides: Value) -> HybridSearchRequest {
    let mut wire = json!({
        "query": "needle", "documents_collection": "documents",
        "embeddings_collection": "embeddings", "search_fields": ["content"],
        "threshold": 0.0, "limit": 10,
    });
    wire.as_object_mut()
        .unwrap()
        .extend(overrides.as_object().unwrap().clone());
    serde_json::from_value(wire).unwrap()
}

/// One document only the text leg finds and one only the vector leg finds.
async fn seeded() -> NativeBackend {
    let backend = NativeBackend::new();
    for (key, content) in [("by-text", "needle"), ("by-vector", "unrelated")] {
        backend
            .create_document("documents", json!({"_key": key, "content": content}))
            .await
            .unwrap();
    }
    backend
        .create_document(
            "embeddings",
            json!({"_key": "e", "document_id": "documents/by-vector", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    backend
}

fn cache() -> InMemoryCache {
    InMemoryCache::new(CacheConfig {
        enabled: true,
        ..Default::default()
    })
}

fn ids(response: &Value) -> Vec<&str> {
    let mut ids: Vec<&str> = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["document_id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids
}

#[tokio::test]
async fn a_failed_text_leg_fails_the_request_and_caches_nothing() {
    let down = Arc::new(AtomicBool::new(true));
    let state = AppState::new(TextOutage {
        inner: seeded().await,
        down: down.clone(),
    })
    .with_embedder(FixedEmbedder)
    .with_cache(cache());

    for _ in 0..2 {
        let error = hybrid_search(State(state.clone()), Json(request(json!({}))))
            .await
            .expect_err("a vector-only answer hides the failed text leg");
        assert!(
            matches!(&error.0, CogniGraphError::BackendError(message) if message.contains("synthetic failure")),
            "{error:?}"
        );
    }

    // The outage left nothing in the result cache: the next answer is fresh
    // and has both legs.
    down.store(false, Ordering::SeqCst);
    let recovered = hybrid_search(State(state.clone()), Json(request(json!({}))))
        .await
        .unwrap()
        .0;
    assert!(recovered.get("cached").is_none(), "{recovered}");
    assert!(recovered.get("bm25").is_none(), "{recovered}");
    assert_eq!(
        ids(&recovered),
        ["documents/by-text", "documents/by-vector"]
    );
}

#[tokio::test]
async fn a_missing_documents_collection_is_not_found_rather_than_vector_only() {
    let backend = NativeBackend::new();
    backend
        .create_document(
            "embeddings",
            json!({"_key": "e", "document_id": "documents/gone", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    let state = AppState::new(backend).with_embedder(FixedEmbedder);
    let error = hybrid_search(State(state), Json(request(json!({}))))
        .await
        .expect_err("the text leg has no collection to search");
    assert!(
        matches!(&error.0, CogniGraphError::CollectionNotFound(name) if name == "documents"),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_system_collection_as_the_text_source_is_forbidden() {
    let state = AppState::new(seeded().await).with_embedder(FixedEmbedder);
    let error = hybrid_search(
        State(state),
        Json(request(json!({"documents_collection": "_users"}))),
    )
    .await
    .expect_err("the text leg may not read a system collection");
    assert!(
        matches!(error.0, CogniGraphError::Forbidden(_)),
        "{error:?}"
    );
}

/// An empty collection is not a failure: the text leg found nothing and the
/// vector leg answers. The chunk's source does not exist, so the chunk is
/// returned as itself.
#[tokio::test]
async fn an_empty_documents_collection_still_answers_from_the_vector_leg() {
    let backend = NativeBackend::new();
    backend
        .ensure_collection("documents", CollectionType::Document)
        .await
        .unwrap();
    backend
        .create_document(
            "embeddings",
            json!({"_key": "e", "document_id": "documents/gone", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    let state = AppState::new(backend).with_embedder(FixedEmbedder);
    let response = hybrid_search(State(state), Json(request(json!({}))))
        .await
        .unwrap()
        .0;
    assert!(response.get("bm25").is_none(), "{response}");
    assert_eq!(ids(&response), ["embeddings/e"]);
}

/// The side-view leg is opt-in and stays best-effort: a store with no side
/// views yet answers from the other two legs and says so.
#[tokio::test]
async fn a_missing_side_view_collection_is_still_reported_not_fatal() {
    let state = AppState::new(seeded().await).with_embedder(FixedEmbedder);
    let response = hybrid_search(
        State(state),
        Json(request(json!({"include_side_views": true}))),
    )
    .await
    .unwrap()
    .0;
    assert!(
        response["side_views"]
            .as_str()
            .is_some_and(|note| note.starts_with("skipped: ")),
        "{response}"
    );
    assert!(response.get("bm25").is_none(), "{response}");
    assert_eq!(ids(&response), ["documents/by-text", "documents/by-vector"]);
}
