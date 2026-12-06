//! Equal cosine scores in semantic search keep the vector search's order,
//! which breaks ties by key, so identical requests against unchanged data
//! return identical bodies, including when the tie falls on the `limit`
//! boundary.

use super::*;
use cognigraph_native::NativeBackend;
use serde_json::json;

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

const REPEATS: usize = 40;

/// Two documents with the same vector, the higher key written first.
async fn tied_state() -> AppState {
    let backend = NativeBackend::new();
    for key in ["b", "a"] {
        backend
            .create_document("embeddings", json!({"_key": key, "embedding": [1.0, 0.0]}))
            .await
            .unwrap();
    }
    AppState::new(backend).with_embedder(FixedEmbedder)
}

async fn ids(state: &AppState, limit: usize) -> Vec<String> {
    let request: SemanticSearchRequest =
        serde_json::from_value(json!({"query": "q", "threshold": 0.0, "limit": limit})).unwrap();
    let body = semantic_search(State(state.clone()), Json(request))
        .await
        .unwrap_or_else(|_| panic!("semantic search failed"))
        .0;
    body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["document_id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn equal_cosine_scores_are_ordered_by_document_id() {
    let state = tied_state().await;
    for _ in 0..REPEATS {
        assert_eq!(ids(&state, 2).await, ["embeddings/a", "embeddings/b"]);
    }
}

#[tokio::test]
async fn a_tie_on_the_limit_boundary_returns_the_same_document_every_time() {
    let state = tied_state().await;
    for _ in 0..REPEATS {
        assert_eq!(ids(&state, 1).await, ["embeddings/a"]);
    }
}
