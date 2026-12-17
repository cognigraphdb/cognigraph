//! A traversal's path variable carries the same `score` in the in-memory
//! reference engine as in Native: the product of the edge confidences
//! (missing or non-numeric counts as 1.0) times the default decay of 0.8 per
//! edge, 1.0 at depth zero. Both engines answer the same queries over the
//! same rows, with constant and correlated starts, at depth zero and beyond.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_and_execute_backend};
use serde_json::{Value, json};

fn vertex(key: &str) -> Value {
    json!({ "_key": key, "_id": format!("c/{key}"), "name": key })
}

fn edge(key: &str, from: &str, to: &str, confidence: Option<Value>) -> Value {
    let mut edge = json!({
        "_key": key,
        "_id": format!("edges/{key}"),
        "_from": format!("c/{from}"),
        "_to": format!("c/{to}"),
    });
    if let Some(confidence) = confidence {
        edge["confidence"] = confidence;
    }
    edge
}

/// `a -0.5-> b -"high"-> d`, `a -2-> e -(none)-> d`, `b -0.25-> e`,
/// `d -null-> a` (a cycle back to the start).
fn graph() -> (Vec<Value>, Vec<Value>) {
    let vertices = ["a", "b", "d", "e"].map(vertex).to_vec();
    let edges = vec![
        edge("ab", "a", "b", Some(json!(0.5))),
        edge("bd", "b", "d", Some(json!("high"))),
        edge("ae", "a", "e", Some(json!(2))),
        edge("ed", "e", "d", None),
        edge("be", "b", "e", Some(json!(0.25))),
        edge("da", "d", "a", Some(Value::Null)),
    ];
    (vertices, edges)
}

struct Engines {
    reference: InMemoryDataset,
    native: NativeBackend,
}

async fn engines(vertices: Vec<Value>, edges: Vec<Value>) -> Engines {
    let native = NativeBackend::new();
    native
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    native
        .ensure_collection("edges", CollectionType::Edge)
        .await
        .unwrap();
    for row in &vertices {
        native.create_document("c", row.clone()).await.unwrap();
    }
    for row in &edges {
        native.create_edge("edges", row.clone()).await.unwrap();
    }
    // The reference engine reads the rows as Native stored them (with the
    // fields Native adds), so whole paths can be compared.
    let mut reference = InMemoryDataset::new();
    for collection in ["c", "edges"] {
        let stored = parse_and_execute_backend(
            &format!("FOR x IN {collection} RETURN x"),
            &native,
            &HashMap::new(),
        )
        .await
        .unwrap();
        reference.insert_collection(collection, stored);
    }
    Engines { reference, native }
}

impl Engines {
    /// Runs `query` in both engines, asserts they agree and returns the rows.
    async fn both(&self, query: &str) -> Vec<Value> {
        let reference = parse_and_execute(query, &self.reference, &HashMap::new())
            .unwrap_or_else(|e| panic!("reference {query}: {e}"));
        let native = parse_and_execute_backend(query, &self.native, &HashMap::new())
            .await
            .unwrap_or_else(|e| panic!("native {query}: {e}"));
        assert_eq!(reference, native, "{query}: engines differ");
        reference
    }
}

fn close(actual: &Value, expected: f64) -> bool {
    actual
        .as_f64()
        .is_some_and(|value| (value - expected).abs() < 1e-12)
}

#[tokio::test]
async fn depth_zero_scores_one_over_an_empty_edge_collection() {
    let engines = engines(vec![vertex("a")], Vec::new()).await;
    let rows = engines
        .both(r#"FOR v, e, p IN 0..0 OUTBOUND "c/a" edges RETURN p.score"#)
        .await;
    assert_eq!(rows, vec![json!(1.0)]);
}

#[tokio::test]
async fn constant_start_scores_agree_at_every_depth() {
    let (vertices, edges) = graph();
    let engines = engines(vertices, edges).await;
    let rows = engines
        .both(
            r#"FOR v, e, p IN 0..3 OUTBOUND "c/a" edges
               SORT p.depth, p.score DESC, v._id
               RETURN { id: v._id, depth: p.depth, score: p.score }"#,
        )
        .await;
    let expected = [
        ("c/a", 0, 1.0),
        ("c/e", 1, 2.0 * 0.8),
        ("c/b", 1, 0.5 * 0.8),
        ("c/d", 2, 2.0 * 0.64),
        ("c/d", 2, 0.5 * 0.64),
        ("c/e", 2, 0.5 * 0.25 * 0.64),
        ("c/d", 3, 0.5 * 0.25 * 0.512),
    ];
    assert_eq!(rows.len(), expected.len(), "{rows:?}");
    for (row, (id, depth, score)) in rows.iter().zip(expected) {
        assert_eq!(row["id"], json!(id), "{rows:?}");
        assert_eq!(row["depth"], json!(depth), "{rows:?}");
        assert!(close(&row["score"], score), "{row} should score {score}");
    }
}

#[tokio::test]
async fn correlated_start_scores_agree() {
    let (vertices, edges) = graph();
    let engines = engines(vertices, edges).await;
    let rows = engines
        .both(
            "FOR s IN c
               FOR v, e, p IN 0..2 OUTBOUND s._id edges
               SORT s._id, p.depth, p.score DESC, v._id
               RETURN [s._id, v._id, p.score]",
        )
        .await;
    assert!(rows.iter().all(|row| row[2].is_number()), "{rows:?}");
    assert!(rows.contains(&json!(["c/d", "c/d", 1.0])), "{rows:?}");
    assert!(
        rows.iter()
            .any(|row| row[0] == "c/d" && row[1] == "c/a" && close(&row[2], 0.8)),
        "a null confidence counts as 1.0: {rows:?}"
    );
}

#[tokio::test]
async fn filters_and_projections_on_the_score_agree() {
    let (vertices, edges) = graph();
    let engines = engines(vertices, edges).await;
    let kept = engines
        .both(
            r#"FOR v, e, p IN 1..2 OUTBOUND "c/a" edges
               FILTER p.score >= 0.4
               SORT v._id, p.score
               RETURN v._id"#,
        )
        .await;
    assert_eq!(kept, vec![json!("c/b"), json!("c/d"), json!("c/e")]);
    for direction in ["INBOUND", "ANY"] {
        engines
            .both(&format!(
                r#"FOR v, e, p IN 0..2 {direction} "c/d" edges
                   SORT p.depth, p.score, v._id
                   RETURN [v._id, p.depth, p.score]"#
            ))
            .await;
    }
}

#[tokio::test]
async fn whole_paths_agree() {
    let (vertices, edges) = graph();
    let engines = engines(vertices, edges).await;
    let rows = engines
        .both(
            r#"FOR v, e, p IN 0..2 OUTBOUND "c/a" edges
               SORT p.depth, p.score DESC, v._id
               RETURN p"#,
        )
        .await;
    assert!(rows.iter().all(|path| path.get("score").is_some()));
}
