//! Equal scores in graph-augmented search are ordered by document id, on
//! the fresh path and when a weak cache hit is fused in, so identical
//! requests against unchanged data return identical bodies.

use std::sync::Arc;

use super::tests::seeded_state;
use super::*;
use cognigraph_cache::CacheHit;
use cognigraph_core::{GraphBackend, SearchHit};
use cognigraph_native::NativeBackend;
use serde_json::json;

/// Requests per check. Each fused ranking is built in a new map, so an order
/// taken from the map differs between requests.
const REPEATS: usize = 40;

fn request(limit: usize) -> GraphAugmentedRequest {
    serde_json::from_value(json!({
        "query": "who supplies what",
        "collection": "embeddings",
        "threshold": 0.0,
        "limit": limit,
    }))
    .unwrap()
}

/// The seed `entities/a` reaches `b` and `c` over one edge each with the
/// same confidence, so `b` and `c` tie; a limit of 2 cuts between them.
#[tokio::test]
async fn a_graph_tie_on_the_limit_boundary_keeps_the_lower_document_id() {
    let state = seeded_state().await;
    for _ in 0..REPEATS {
        let body = graph_augmented_search(State(state.clone()), Json(request(2)))
            .await
            .unwrap_or_else(|_| panic!("graph-augmented search failed"))
            .0;
        let ids: Vec<_> = body["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["document_id"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ids, ["entities/a", "entities/b"], "{body}");
    }
}

/// A fresh row at rank 0 and a cached-only row at rank 0 with weight 1.0
/// fuse to the same score, 1 / 61. The fresh row has the higher id.
#[tokio::test]
async fn a_cache_assisted_tie_is_ordered_by_document_id() {
    let backend = NativeBackend::new();
    for key in ["a", "b"] {
        backend
            .create_document("entities", json!({"_key": key}))
            .await
            .unwrap();
    }
    let cached = CacheHit {
        results: Arc::new(vec![SearchHit {
            document: json!({"document_id": "entities/a"}),
            score: 1.0,
            source: Some("graph-augmented".into()),
        }]),
        similarity: 0.9,
        meta: None,
    };
    let assisted = (cached, 1.0);
    let fresh = || vec![json!({"document_id": "entities/b", "score": 0.9, "source": "semantic"})];
    for _ in 0..REPEATS {
        let both = merge_assisted_results(&backend, fresh(), Some(&assisted), 2).await;
        let ids: Vec<_> = both.iter().map(|row| row["document_id"].clone()).collect();
        assert_eq!(ids, [json!("entities/a"), json!("entities/b")]);
        assert_eq!(
            both[0]["score"].as_f64().unwrap().to_bits(),
            both[1]["score"].as_f64().unwrap().to_bits(),
            "an exact tie"
        );
        let first = merge_assisted_results(&backend, fresh(), Some(&assisted), 1).await;
        assert_eq!(first[0]["document_id"], "entities/a");
    }
}
