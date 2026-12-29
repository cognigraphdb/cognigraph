//! `OPTIONS { k }` on a traversal with a target: the best paths in the
//! in-memory engine, by hand on small graphs. `shortest_path.rs` in the Native
//! crate holds both engines to the same rows on random ones.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

/// Edges as `from`, `to` and confidence, their keys the places in the list.
fn graph(edges: &[(&str, &str, f64)]) -> InMemoryDataset {
    let edges = edges
        .iter()
        .enumerate()
        .map(|(key, (from, to, confidence))| {
            json!({"_key": key.to_string(), "_id": format!("rel/{key}"), "confidence": confidence,
            "_from": format!("n/{from}"), "_to": format!("n/{to}")})
        });
    let vertices = ["a", "b", "c", "d"];
    let vertices = vertices.map(|key| json!({"_key": key, "_id": format!("n/{key}")}));
    InMemoryDataset::new()
        .with_collection("n", vertices.to_vec())
        .with_collection("rel", edges.collect())
        .with_collection(
            "pairs",
            vec![
                json!({"_key": "1", "to": "n/b"}),
                json!({"_key": "2"}),
                json!({"_key": "3", "to": "n/c"}),
                json!({"_key": "4", "to": "n/nowhere"}),
            ],
        )
}

fn run(graph: &InMemoryDataset, query: &str) -> Value {
    let found = parse_and_execute(query, graph, &HashMap::new());
    json!(found.unwrap_or_else(|error| panic!("{query}: {error}")))
}

/// The paths from `n/a` to `n/b`, each as the keys of its edges.
fn found(graph: &InMemoryDataset, options: &str, rest: &str) -> Vec<String> {
    let query = format!(
        "FOR v, e, p IN 1..5 OUTBOUND \"n/a\" TO \"n/b\" rel OPTIONS {{ {options} }} {rest}
         RETURN CONCAT_SEPARATOR(\" \", p.edges[*]._key)"
    );
    let found = run(graph, &query);
    let found = found.as_array().unwrap().iter();
    found.map(|path| path.as_str().unwrap().into()).collect()
}

/// One weak edge, two strong ones by `c`, the second doubled, and three by `c`
/// and `d`. `c` leads back to `a`, and `b` to `d`.
fn ways() -> InMemoryDataset {
    graph(&[
        ("a", "b", 0.1),
        ("a", "c", 0.9),
        ("c", "b", 0.5),
        ("c", "b", 0.9),
        ("c", "d", 1.0),
        ("d", "b", 1.0),
        ("c", "a", 1.0),
        ("b", "d", 1.0),
    ])
}

#[test]
fn the_best_paths_come_first() {
    let ways = ways();
    // By steps the confidences decide between paths of the same length.
    let steps = ["0", "1 3", "1 2", "1 4 5"];
    // 0.9 · 0.9 · 0.8², 0.9 · 0.8³, 0.9 · 0.5 · 0.8², 0.1 · 0.8.
    let score = ["1 3", "1 4 5", "1 2", "0"];
    for (prefer, all) in [("steps", steps), ("score", score)] {
        for k in 1..=5 {
            let options = format!("prefer: \"{prefer}\", k: {k}");
            assert_eq!(found(&ways, &options, ""), all[..k.min(4)], "{options}");
        }
        assert_eq!(found(&ways, &format!("prefer: \"{prefer}\""), ""), all[..1]);
    }
}

#[test]
fn a_filter_and_a_limit_see_the_paths_that_were_found() {
    let ways = ways();
    assert_eq!(found(&ways, "k: 3", "FILTER p.depth > 1"), ["1 3", "1 2"]);
    assert_eq!(found(&ways, "k: 3", "LIMIT 1, 1"), ["1 3"]);
    assert_eq!(
        found(&ways, "k: 4, minConfidence: 0.6", ""),
        ["1 3", "1 4 5"]
    );
}

#[test]
fn every_row_gets_the_paths_of_its_own_pair() {
    let query = "FOR d IN pairs LET found = (
                    FOR v, e, p IN 1..5 OUTBOUND \"n/a\" TO d.to rel OPTIONS { k: 2 }
                    RETURN CONCAT_SEPARATOR(\" \", p.edges[*]._key))
                 SORT d._key RETURN [d._key, found]";
    assert_eq!(
        run(&ways(), query),
        json!([["1", ["0", "1 3"]], ["2", []], ["3", ["1"]], ["4", []]])
    );
}

#[test]
fn from_a_document_to_itself_there_is_one_path() {
    for (range, wanted) in [("0..5", json!([0])), ("1..5", json!([]))] {
        let query = format!(
            "FOR v, e, p IN {range} OUTBOUND \"n/a\" TO \"n/a\" rel OPTIONS {{ k: 9 }} RETURN p.depth"
        );
        assert_eq!(run(&ways(), &query), wanted, "{range}");
    }
}

#[test]
fn equal_paths_come_in_the_order_of_a_traversal() {
    // All of them worth the same: the first edge decides, then the second.
    let same = graph(&[
        ("a", "d", 1.0),
        ("a", "c", 1.0),
        ("c", "b", 1.0),
        ("d", "b", 1.0),
        ("a", "c", 1.0),
        ("d", "b", 1.0),
    ]);
    for prefer in ["steps", "score"] {
        let options = format!("prefer: \"{prefer}\", k: 9");
        assert_eq!(found(&same, &options, ""), ["0 3", "0 5", "1 2", "4 2"]);
    }
}
