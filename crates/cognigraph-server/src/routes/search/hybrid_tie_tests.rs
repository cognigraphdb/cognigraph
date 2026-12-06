//! Equal fused scores are ordered by document id, so identical hybrid
//! requests against unchanged data return identical bodies, including when
//! the tie falls on the `limit` boundary.

use super::*;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::json;

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// Requests per check. Each request fuses into a new map, so an order taken
/// from the map differs between requests.
const REPEATS: usize = 40;

/// `documents/b` is found only by the text leg and `documents/a` only by the
/// vector leg, each at rank 0: with equal weights both fuse to 0.5 / 61.
/// The text-only document is written first, so neither write order nor leg
/// order puts `a` first.
async fn tied_state() -> AppState {
    let backend = NativeBackend::new();
    backend
        .create_document("documents", json!({"_key": "b", "content": "alpha"}))
        .await
        .unwrap();
    backend
        .create_document("documents", json!({"_key": "a", "content": "beta"}))
        .await
        .unwrap();
    backend
        .create_document(
            "embeddings",
            json!({"_key": "e1", "document_id": "documents/a", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    AppState::new(backend).with_embedder(FixedEmbedder)
}

fn request(limit: usize) -> HybridSearchRequest {
    serde_json::from_value(json!({"query": "alpha", "threshold": 0.0, "limit": limit})).unwrap()
}

async fn ids(state: &AppState, limit: usize) -> (Vec<String>, Vec<f64>) {
    let body = hybrid_search(State(state.clone()), Json(request(limit)))
        .await
        .unwrap_or_else(|_| panic!("hybrid search failed"))
        .0;
    let rows = body["results"].as_array().unwrap();
    (
        rows.iter()
            .map(|row| row["document_id"].as_str().unwrap().to_owned())
            .collect(),
        rows.iter()
            .map(|row| row["score"].as_f64().unwrap())
            .collect(),
    )
}

#[tokio::test]
async fn equal_fused_scores_are_ordered_by_document_id() {
    let state = tied_state().await;
    for _ in 0..REPEATS {
        let (order, scores) = ids(&state, 2).await;
        assert_eq!(order, ["documents/a", "documents/b"]);
        assert_eq!(scores[0].to_bits(), scores[1].to_bits(), "an exact tie");
    }
}

#[tokio::test]
async fn a_tie_on_the_limit_boundary_returns_the_same_document_every_time() {
    let state = tied_state().await;
    for _ in 0..REPEATS {
        assert_eq!(ids(&state, 1).await.0, ["documents/a"]);
    }
}
