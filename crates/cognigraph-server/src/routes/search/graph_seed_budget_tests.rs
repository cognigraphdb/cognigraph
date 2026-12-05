//! Graph-augmented search spends one traversal budget per request, across
//! all of its seeds, and lists every seed it did not expand in `warnings`.
use super::*;
use cognigraph_core::{CollectionType, GraphBackend, MAX_TRAVERSAL_PATHS};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// `seeds` seed documents `s0000`.. matching the query, each linked to its
/// own `leaves` leaf documents, plus extra `(from, to)` edges.
async fn star_state(seeds: &[(&str, usize)]) -> AppState {
    let backend = NativeBackend::new();
    backend
        .ensure_collection("entities", CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection("document_relations", CollectionType::Edge)
        .await
        .unwrap();
    let (mut documents, mut edges) = (Vec::new(), Vec::new());
    for (seed, leaves) in seeds {
        documents.push(json!({"_key": seed, "embedding": [1.0, 0.0]}));
        for leaf in 0..*leaves {
            let key = format!("{seed}-{leaf:05}");
            edges.push(json!({
                "_key": format!("e-{key}"),
                "_from": format!("entities/{seed}"),
                "_to": format!("entities/{key}"),
                "relation_type": "LINKS",
            }));
            documents.push(json!({"_key": key}));
        }
    }
    backend.bulk_insert("entities", documents).unwrap();
    backend.bulk_insert("document_relations", edges).unwrap();
    AppState::new(backend).with_embedder(FixedEmbedder)
}

async fn search(state: AppState, seed_limit: usize) -> Value {
    let request: GraphAugmentedRequest = serde_json::from_value(json!({
        "query": "anything",
        "collection": "entities",
        "threshold": 0.5,
        "seed_limit": seed_limit,
        "max_depth": 1,
        "limit": 1000,
    }))
    .unwrap();
    graph_augmented_search(State(state), Json(request))
        .await
        .unwrap()
        .0
}

/// The `unexpanded_seeds` warning's `(document_id, reason)` pairs.
fn unexpanded(response: &Value) -> Vec<(String, String)> {
    let warnings = response["warnings"].as_array().cloned().unwrap_or_default();
    let Some(warning) = warnings
        .iter()
        .find(|warning| warning["code"] == "unexpanded_seeds")
    else {
        return Vec::new();
    };
    warning["seeds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|seed| {
            (
                seed["document_id"].as_str().unwrap().to_string(),
                seed["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn found(response: &Value, document_id: &str) -> bool {
    response["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["document_id"] == document_id)
}

#[tokio::test]
async fn a_seed_past_its_own_path_budget_is_listed_and_the_others_expand() {
    let state = star_state(&[("big", MAX_TRAVERSAL_PATHS + 1), ("small", 1)]).await;
    let response = search(state, 5).await;

    let unexpanded = unexpanded(&response);
    assert_eq!(unexpanded.len(), 1, "{unexpanded:?}");
    assert_eq!(unexpanded[0].0, "entities/big");
    assert!(
        unexpanded[0].1.contains("expands more than"),
        "{}",
        unexpanded[0].1
    );
    assert!(found(&response, "entities/small-00000"));
    assert!(!found(&response, "entities/big-00000"));
    // Both seeds keep their own rows.
    assert!(found(&response, "entities/big"));
    assert!(found(&response, "entities/small"));
}

#[tokio::test]
async fn the_maximum_seed_limit_shares_one_path_budget() {
    // 1000 seeds of 11 paths each: 909 seeds fit in 10,000 paths, the 910th
    // and every later seed is not expanded.
    let keys: Vec<String> = (0..1000).map(|seed| format!("s{seed:04}")).collect();
    let seeds: Vec<(&str, usize)> = keys.iter().map(|key| (key.as_str(), 11)).collect();
    let response = search(star_state(&seeds).await, 1000).await;

    let unexpanded = unexpanded(&response);
    assert_eq!(
        unexpanded.len(),
        91,
        "{:?}",
        &unexpanded[..3.min(unexpanded.len())]
    );
    assert_eq!(unexpanded[0].0, "entities/s0909");
    assert_eq!(unexpanded[90].0, "entities/s0999");
    assert!(
        unexpanded
            .iter()
            .all(|(_, reason)| reason.contains("traversal budget")),
        "{:?}",
        unexpanded[0]
    );
    assert_eq!(response["seeds"], 1000);
}

#[tokio::test]
async fn a_request_within_the_budget_has_no_unexpanded_seeds_warning() {
    let response = search(star_state(&[("a", 3), ("b", 3)]).await, 5).await;
    assert!(unexpanded(&response).is_empty(), "{response}");
    assert!(found(&response, "entities/a-00002"));
    assert!(found(&response, "entities/b-00000"));
}

#[tokio::test]
async fn once_the_budget_is_spent_a_smaller_later_seed_is_not_expanded() {
    // The first seed fits, the second does not, and the third would fit in
    // what is left but the budget is spent: expansion stops at the first
    // seed that does not fit, so the work a request does stays bounded.
    let state = star_state(&[("s1", MAX_TRAVERSAL_PATHS - 5), ("s2", 10), ("s3", 1)]).await;
    let response = search(state, 5).await;
    let unexpanded: Vec<String> = unexpanded(&response)
        .into_iter()
        .map(|(seed, _)| seed)
        .collect();
    assert_eq!(unexpanded, ["entities/s2", "entities/s3"]);
    assert!(found(&response, "entities/s1-00000"));
}

#[tokio::test]
async fn a_missing_edge_collection_is_an_empty_graph_without_a_warning() {
    let state = star_state(&[("a", 1)]).await;
    let request: GraphAugmentedRequest = serde_json::from_value(json!({
        "query": "anything",
        "collection": "entities",
        "edge_collection": "no_such_edges",
        "threshold": 0.5,
    }))
    .unwrap();
    let response = graph_augmented_search(State(state), Json(request))
        .await
        .unwrap()
        .0;
    assert!(response.get("warnings").is_none(), "{response}");
    assert!(found(&response, "entities/a"));
}
