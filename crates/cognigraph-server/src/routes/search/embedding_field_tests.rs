//! Search responses and cached results never carry a stored vector, and a
//! request that asks for one with `include_embedding: true` is refused
//! rather than answered without it.

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::state::AppState;

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// Documents with inline vectors (each is its own search hit), one chunk
/// pointing at a source that also stores a vector, and an edge to a
/// neighbour with a vector.
async fn state() -> AppState {
    let backend = NativeBackend::new();
    for document in [
        json!({"_key": "inline", "title": "needle inline", "embedding": [1.0, 0.0]}),
        json!({"_key": "chunk", "document_id": "sources/a", "embedding": [0.9, 0.1]}),
    ] {
        backend
            .create_document("embeddings", document)
            .await
            .unwrap();
    }
    for (collection, document) in [
        (
            "sources",
            json!({"_key": "a", "title": "needle source", "embedding": [0.5, 0.5]}),
        ),
        (
            "neighbours",
            json!({"_key": "n", "title": "neighbour", "embedding": [0.0, 1.0]}),
        ),
        (
            "documents",
            json!({"_key": "d", "content": "needle text", "embedding": [0.2, 0.8]}),
        ),
    ] {
        backend.create_document(collection, document).await.unwrap();
    }
    backend
        .upsert_edge(
            "document_relations",
            "embeddings/inline",
            "neighbours/n",
            "LINKS",
            json!({}),
        )
        .await
        .unwrap();
    AppState::new(backend)
        .with_embedder(FixedEmbedder)
        .with_cache(InMemoryCache::new(CacheConfig {
            enabled: true,
            ..Default::default()
        }))
}

async fn post(state: &AppState, path: &str, body: Value) -> Value {
    let (status, body) = send(state, path, body).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body
}

async fn send(state: &AppState, path: &str, body: Value) -> (StatusCode, Value) {
    let app = axum::Router::new()
        .nest("/search", super::router())
        .with_state(state.clone());
    let response = app
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 10_000_000).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// Every document object in the response's rows, wherever the route puts it.
fn documents(response: &Value) -> Vec<&Value> {
    response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row.get("document").unwrap_or(row))
        .collect()
}

fn vectors(response: &Value) -> usize {
    documents(response)
        .iter()
        .filter(|document| document.get("embedding").is_some())
        .count()
}

#[tokio::test]
async fn search_rows_never_carry_stored_vectors_and_asking_for_them_is_refused() {
    let state = state().await;
    for (path, body) in [
        (
            "/search/vector",
            json!({"vector": [1.0, 0.0], "threshold": 0.0}),
        ),
        (
            "/search/semantic",
            json!({"query": "needle", "threshold": 0.0}),
        ),
        (
            "/search/hybrid",
            json!({"query": "needle", "threshold": 0.0, "search_fields": ["content", "title"]}),
        ),
        (
            "/search/graph-augmented",
            json!({"query": "needle", "threshold": 0.0}),
        ),
    ] {
        let plain = post(&state, path, body.clone()).await;
        assert!(documents(&plain).len() >= 2, "{path}: {plain}");
        assert_eq!(vectors(&plain), 0, "{path}: {plain}");
        // The rest of the document is still there.
        assert!(
            documents(&plain).iter().any(
                |document| document.get("title").is_some() || document.get("content").is_some()
            ),
            "{path}: {plain}"
        );

        // Asked again, the cached answer holds no vector either.
        if path != "/search/vector" {
            let again = post(&state, path, body.clone()).await;
            assert_eq!(again["cached"], json!(true), "{path}: {again}");
            assert_eq!(vectors(&again), 0, "{path}: {again}");
        }

        let mut unasked = body.clone();
        unasked["include_embedding"] = json!(false);
        assert_eq!(vectors(&post(&state, path, unasked).await), 0, "{path}");
        let mut asked = body;
        asked["include_embedding"] = json!(true);
        let (status, refused) = send(&state, path, asked).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {refused}");
        let error = refused["error"].as_str().unwrap_or_default();
        assert!(error.contains("include_embedding"), "{path}: {error}");
        assert!(error.contains("export a snapshot"), "{path}: {error}");
    }
}

#[tokio::test]
async fn only_the_top_level_vector_field_is_left_out() {
    let state = state().await;
    state
        .backend
        .create_document(
            "embeddings",
            json!({
                "_key": "nested",
                "embedding": [0.99, 0.01],
                "meta": {"embedding": "kept: not the stored vector"},
            }),
        )
        .await
        .unwrap();
    let response = post(
        &state,
        "/search/vector",
        json!({"vector": [1.0, 0.0], "threshold": 0.0}),
    )
    .await;
    let nested = documents(&response)
        .into_iter()
        .find(|document| document["_key"] == "nested")
        .expect("nested document found");
    assert!(nested.get("embedding").is_none());
    assert_eq!(nested["meta"]["embedding"], "kept: not the stored vector");
}
