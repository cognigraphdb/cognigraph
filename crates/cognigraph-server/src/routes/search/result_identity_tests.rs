//! Two queries that normalize to one cache key are the same query only when
//! the provider gives them the same vector. A case-sensitive provider embeds
//! "IT" and "it" as orthogonal vectors; each must get the answer its own
//! vector finds, on every cached route, and an exact repeat still hits.

use axum::Json;
use axum::extract::State;
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use crate::state::AppState;

/// "IT" points at row `a`; "it" and the whitespace variant "IT " at row `b`.
struct CaseSensitive;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for CaseSensitive {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(texts
            .iter()
            .map(|text| match *text {
                "IT" => vec![1.0, 0.0],
                _ => vec![0.0, 1.0],
            })
            .collect())
    }
}

async fn state() -> AppState {
    let backend = NativeBackend::new();
    for (key, vector) in [("a", [1.0, 0.0]), ("b", [0.0, 1.0])] {
        backend
            .create_document(
                "emb",
                json!({"_key": key, "content": "unrelated words", "embedding": vector}),
            )
            .await
            .unwrap();
    }
    backend
        .ensure_collection("document_relations", CollectionType::Edge)
        .await
        .unwrap();
    AppState::new(backend)
        .with_embedder(CaseSensitive)
        .with_cache(InMemoryCache::new(CacheConfig {
            enabled: true,
            ..Default::default()
        }))
}

fn ids(response: &Value) -> Vec<String> {
    response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["document_id"].as_str().unwrap().to_string())
        .collect()
}

/// Runs `search` for each query in turn and checks the answer and whether
/// it came from the cache.
async fn walk<F, Fut>(search: F)
where
    F: Fn(&'static str) -> Fut,
    Fut: std::future::Future<Output = Value>,
{
    for (query, expected, cached) in [
        ("IT", "emb/a", false),
        // Same normalized text, orthogonal vector: a fresh answer.
        ("it", "emb/b", false),
        // A whitespace variant with the vector the entry now holds.
        ("IT ", "emb/b", true),
        ("IT", "emb/a", false),
        // An exact repeat is still served from the cache.
        ("IT", "emb/a", true),
    ] {
        let response = search(query).await;
        assert_eq!(ids(&response), [expected], "{query:?}: {response}");
        assert_eq!(
            response.get("cached") == Some(&json!(true)),
            cached,
            "{query:?}: {response}"
        );
        assert_ne!(
            response.get("cached"),
            Some(&json!("assisted")),
            "{response}"
        );
    }
}

#[tokio::test]
async fn semantic_answers_each_vector_with_its_own_rows() {
    let state = state().await;
    walk(|query| {
        let state = state.clone();
        async move {
            let req = serde_json::from_value(
                json!({"query": query, "collection": "emb", "threshold": 0.9}),
            )
            .unwrap();
            super::semantic::semantic_search(State(state), Json(req))
                .await
                .unwrap()
                .0
        }
    })
    .await;
}

#[tokio::test]
async fn hybrid_answers_each_vector_with_its_own_rows() {
    let state = state().await;
    walk(|query| {
        let state = state.clone();
        async move {
            let req = serde_json::from_value(json!({
                "query": query, "documents_collection": "emb",
                "embeddings_collection": "emb", "search_fields": ["content"],
                "threshold": 0.9,
            }))
            .unwrap();
            super::hybrid::hybrid_search(State(state), Json(req))
                .await
                .unwrap()
                .0
        }
    })
    .await;
}

#[tokio::test]
async fn graph_augmented_answers_each_vector_with_its_own_rows() {
    let state = state().await;
    walk(|query| {
        let state = state.clone();
        async move {
            let req = serde_json::from_value(
                json!({"query": query, "collection": "emb", "threshold": 0.9}),
            )
            .unwrap();
            super::graph_augmented::graph_augmented_search(State(state), Json(req))
                .await
                .unwrap()
                .0
        }
    })
    .await;
}
