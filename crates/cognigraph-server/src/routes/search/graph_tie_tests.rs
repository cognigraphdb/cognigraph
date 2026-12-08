//! Equal scores in graph-augmented search are ordered by document id, so
//! identical requests against unchanged data return identical bodies. A
//! weak cache hit reorders these rows with a stable sort, so equal fused
//! values keep this order too.

use super::tests::seeded_state;
use super::*;
use serde_json::json;

/// Requests per check. Each request collects its results in a new map, so an
/// order taken from the map differs between requests.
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
