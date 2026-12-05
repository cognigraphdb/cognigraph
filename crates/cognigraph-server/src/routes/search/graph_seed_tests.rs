//! Graph-augmented results must not depend on the order seeds are expanded
//! in: a seed keeps its own cosine score, and a vertex reached several ways
//! keeps its best path score and its shortest depth.
use super::*;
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

/// A unit vector whose cosine similarity to the query `[1, 0]` is `similarity`.
fn at(similarity: f64) -> Value {
    json!([similarity, (1.0 - similarity * similarity).sqrt()])
}

/// Documents in `entities` with the given similarity to the query (`None`:
/// no embedding, reachable only through the graph), plus outbound edges.
async fn state(documents: &[(&str, Option<f64>)], edges: &[(&str, &str)]) -> AppState {
    let backend = NativeBackend::new();
    for (key, similarity) in documents {
        let mut document = json!({"_key": key});
        if let Some(similarity) = similarity {
            document["embedding"] = at(*similarity);
        }
        backend.create_document("entities", document).await.unwrap();
    }
    for (from, to) in edges {
        backend
            .upsert_edge(
                "document_relations",
                &format!("entities/{from}"),
                &format!("entities/{to}"),
                "LINKS",
                json!({}),
            )
            .await
            .unwrap();
    }
    AppState::new(backend).with_embedder(FixedEmbedder)
}

async fn search(state: AppState) -> Value {
    let request: GraphAugmentedRequest = serde_json::from_value(json!({
        "query": "anything",
        "collection": "entities",
        "threshold": 0.5,
        "path_decay": 0.8,
        "max_depth": 2,
    }))
    .unwrap();
    graph_augmented_search(State(state), Json(request))
        .await
        .unwrap()
        .0
}

/// `(key, source, score rounded to 3 places, depth)` per row, in order.
fn rows(response: &Value) -> Vec<(String, String, f64, Option<u64>)> {
    response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["document_id"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("entities/")
                    .to_string(),
                row["source"].as_str().unwrap().to_string(),
                (row["score"].as_f64().unwrap() * 1000.0).round() / 1000.0,
                row["depth"].as_u64(),
            )
        })
        .collect()
}

fn row(
    key: &str,
    source: &str,
    score: f64,
    depth: Option<u64>,
) -> (String, String, f64, Option<u64>) {
    (key.into(), source.into(), score, depth)
}

#[tokio::test]
async fn a_seed_next_to_a_stronger_seed_keeps_its_own_score_and_source() {
    let state = state(
        &[("a", Some(0.95)), ("b", Some(0.90)), ("c", Some(0.80))],
        &[("a", "b")],
    )
    .await;
    assert_eq!(
        rows(&search(state).await),
        vec![
            row("a", "semantic", 0.95, None),
            row("b", "semantic", 0.9, None),
            row("c", "semantic", 0.8, None),
        ]
    );
}

#[tokio::test]
async fn a_vertex_reached_twice_keeps_the_best_score_and_the_shortest_depth() {
    // s (0.9) reaches v over two hops: 0.9 x 0.8^2 = 0.576 at depth 2.
    // t (0.8) reaches v over one hop: 0.8 x 0.8 = 0.64 at depth 1.
    // s is expanded first, so first-write-wins would keep 0.576 and depth 2.
    let state = state(
        &[("s", Some(0.9)), ("t", Some(0.8)), ("x", None), ("v", None)],
        &[("s", "x"), ("x", "v"), ("t", "v")],
    )
    .await;
    assert_eq!(
        rows(&search(state).await),
        vec![
            row("s", "semantic", 0.9, None),
            row("t", "semantic", 0.8, None),
            row("x", "graph", 0.72, Some(1)),
            row("v", "graph", 0.64, Some(1)),
        ]
    );
}

#[tokio::test]
async fn best_score_and_shortest_depth_are_kept_even_when_they_come_from_different_paths() {
    // s (0.95) reaches v over two hops: 0.95 x 0.64 = 0.608 at depth 2.
    // t (0.6) reaches v over one hop: 0.6 x 0.8 = 0.48 at depth 1.
    let state = state(
        &[
            ("s", Some(0.95)),
            ("t", Some(0.6)),
            ("x", None),
            ("v", None),
        ],
        &[("s", "x"), ("x", "v"), ("t", "v")],
    )
    .await;
    let response = search(state).await;
    let v = rows(&response)
        .into_iter()
        .find(|(key, ..)| key == "v")
        .unwrap();
    assert_eq!(v, row("v", "graph", 0.608, Some(1)), "{response}");
}
