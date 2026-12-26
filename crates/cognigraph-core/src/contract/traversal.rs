//! Confidence filtering cases shared with the release HTTP regression harness.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{CollectionType, Direction, EdgeSource, GraphBackend, TraversalOpts};

#[derive(Deserialize)]
struct Fixture {
    edges: Vec<Value>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    start: String,
    min_depth: u32,
    max_depth: u32,
    direction: Direction,
    min_confidence: Option<f64>,
    path_decay: f64,
    expected: BTreeMap<String, f64>,
}

/// Every edge must meet the inclusive threshold, even below `min_depth`.
/// Missing and nonnumeric confidence default to 1; depth zero has no edges.
pub async fn traversal_confidence_contract(backend: &dyn GraphBackend, prefix: &str) {
    let fixture: Fixture = serde_json::from_str(include_str!("traversal-confidence.json")).unwrap();
    let docs = format!("{prefix}_confidence_docs");
    let rels = format!("{prefix}_confidence_rels");
    backend.drop_collection(&rels).await.ok();
    backend.drop_collection(&docs).await.ok();
    backend
        .ensure_collection(&docs, CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection(&rels, CollectionType::Edge)
        .await
        .unwrap();
    backend
        .create_document(&docs, json!({"_key": "a"}))
        .await
        .unwrap();
    for edge in fixture.edges {
        let from = edge["from"].as_str().unwrap();
        let to = edge["to"].as_str().unwrap();
        backend
            .create_document(&docs, json!({"_key": to}))
            .await
            .unwrap();
        let mut data = json!({"_from": format!("{docs}/{from}"), "_to": format!("{docs}/{to}")});
        if let Some(confidence) = edge.get("confidence") {
            data["confidence"] = confidence.clone();
        }
        backend.create_edge(&rels, data).await.unwrap();
    }

    for case in fixture.cases {
        let paths = backend
            .traverse(
                &format!("{docs}/{}", case.start),
                &TraversalOpts {
                    min_depth: case.min_depth,
                    max_depth: case.max_depth,
                    edges: vec![EdgeSource::new(rels.clone(), case.direction)],
                    min_confidence: case.min_confidence,
                    path_decay: case.path_decay,
                    unique_vertices: Default::default(),
                    target: None,
                },
            )
            .await
            .unwrap();
        let mut actual = BTreeMap::new();
        for path in paths {
            assert_eq!(path.depth, path.edges.len(), "{}", case.name);
            assert_eq!(path.vertices.len(), path.depth + 1, "{}", case.name);
            let key = path
                .vertices
                .iter()
                .map(|v| v["_key"].as_str().unwrap())
                .collect::<Vec<_>>()
                .join("/");
            assert!(actual.insert(key, path.score).is_none(), "{}", case.name);
        }
        assert_eq!(
            actual.keys().collect::<Vec<_>>(),
            case.expected.keys().collect::<Vec<_>>(),
            "{}",
            case.name
        );
        for (path, expected) in case.expected {
            assert!(
                (actual[&path] - expected).abs() < 1e-12,
                "{}: {path} score {} != {expected}",
                case.name,
                actual[&path]
            );
        }
    }

    backend.drop_collection(&rels).await.unwrap();
    backend.drop_collection(&docs).await.unwrap();
}

/// With `unique_vertices` set to `global` each vertex is returned once, by the
/// path with the fewest edges and, of those, the highest score; a vertex
/// nearer than `min_depth` is not returned at all. An edge below
/// `min_confidence` reaches nothing.
pub async fn traversal_unique_vertices_contract(backend: &dyn GraphBackend, prefix: &str) {
    let docs = format!("{prefix}_unique_docs");
    let rels = format!("{prefix}_unique_rels");
    backend.drop_collection(&rels).await.ok();
    backend.drop_collection(&docs).await.ok();
    backend
        .ensure_collection(&docs, CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection(&rels, CollectionType::Edge)
        .await
        .unwrap();
    for key in ["a", "b", "c", "d", "e"] {
        backend
            .create_document(&docs, json!({"_key": key}))
            .await
            .unwrap();
    }
    // Two edges to `b`, the weaker one first; three ways to `c`; a cycle.
    for (key, from, to, confidence) in [
        ("1", "a", "b", json!(0.2)),
        ("2", "a", "b", json!(0.9)),
        ("3", "b", "c", json!(0.9)),
        ("4", "a", "d", json!(0.7)),
        ("5", "d", "c", Value::Null),
        ("6", "c", "e", json!("high")),
        ("7", "c", "a", json!(1)),
        ("8", "e", "e", json!(1)),
    ] {
        let edge = json!({"_key": key, "_from": format!("{docs}/{from}"),
            "_to": format!("{docs}/{to}"), "confidence": confidence});
        backend.create_edge(&rels, edge).await.unwrap();
    }

    for (start, range, direction, least, expected) in [
        ("a", [1, 5], "outbound", None, "2 4 23 236"),
        ("a", [0, 5], "outbound", None, " 2 4 23 236"),
        ("a", [2, 5], "outbound", None, "23 236"),
        ("a", [1, 5], "outbound", Some(0.7), "2 4 23 236"),
        ("a", [1, 5], "outbound", Some(0.95), ""),
        ("d", [1, 9], "outbound", Some(1.0), "5 56 57"),
        ("e", [1, 9], "inbound", None, "6 63 65 632"),
        ("a", [1, 9], "any", None, "2 4 7 76"),
    ] {
        let opts = serde_json::from_value(json!({
            "min_depth": range[0], "max_depth": range[1],
            "edges": [{"collection": rels, "direction": direction}],
            "min_confidence": least, "unique_vertices": "global",
        }))
        .unwrap();
        let paths = backend
            .traverse(&format!("{docs}/{start}"), &opts)
            .await
            .unwrap();
        let mut found: Vec<String> = paths
            .iter()
            .map(|path| {
                let keys = path.edges.iter().map(|edge| edge["_key"].as_str().unwrap());
                keys.collect()
            })
            .collect();
        found.sort_by_key(|keys| (keys.len(), keys.clone()));
        assert_eq!(
            found.join(" "),
            expected,
            "{direction} {range:?} from {start} at {least:?}"
        );
        for path in &paths {
            assert_eq!(path.vertices.len(), path.depth + 1);
            assert_eq!(path.edges.len(), path.depth);
        }
    }

    backend.drop_collection(&rels).await.unwrap();
    backend.drop_collection(&docs).await.unwrap();
}

/// A traversal over several edge collections follows each in its own direction
/// and, at every vertex, in the order listed. Edges of equal keys in two
/// collections are two edges. A collection that does not exist, one listed
/// twice and an empty list are errors.
pub async fn traversal_edge_sources_contract(backend: &dyn GraphBackend, prefix: &str) {
    let docs = format!("{prefix}_sources_docs");
    let [signs, holds] = ["signs", "holds"].map(|name| format!("{prefix}_sources_{name}"));
    for name in [&signs, &holds, &docs] {
        backend.drop_collection(name).await.ok();
    }
    for (name, kind) in [
        (&docs, CollectionType::Document),
        (&signs, CollectionType::Edge),
        (&holds, CollectionType::Edge),
    ] {
        backend.ensure_collection(name, kind).await.unwrap();
    }
    for key in ["a", "b", "c", "d"] {
        let vertex = json!({"_key": key});
        backend.create_document(&docs, vertex).await.unwrap();
    }
    for (collection, key, from, to, confidence) in [
        (&signs, "1", "a", "b", 0.5),
        (&signs, "2", "c", "d", 0.9),
        (&holds, "1", "b", "c", 0.6),
        (&holds, "2", "d", "a", 0.8),
        (&holds, "3", "a", "b", 0.7),
    ] {
        let edge = json!({"_key": key, "_from": format!("{docs}/{from}"),
            "_to": format!("{docs}/{to}"), "confidence": confidence, "in": collection});
        backend.create_edge(collection, edge).await.unwrap();
    }

    let start = format!("{docs}/a");
    let opts = |edges: &[(&str, &str)], unique: &str, least: Option<f64>| -> TraversalOpts {
        let edges = edges.iter().map(|(collection, direction)| {
            let collection = format!("{prefix}_sources_{collection}");
            json!({"collection": collection, "direction": direction})
        });
        serde_json::from_value(json!({"max_depth": 3, "edges": edges.collect::<Vec<_>>(),
            "unique_vertices": unique, "min_confidence": least, "path_decay": 1.0}))
        .unwrap()
    };
    // Each path as its edges, `s` and `h` for the collection they are in.
    for (edges, unique, least, expected) in [
        (
            &[("signs", "outbound"), ("holds", "outbound")][..],
            "path",
            None,
            "s1 h3 s1h1 h3h1 s1h1s2 h3h1s2",
        ),
        (
            &[("holds", "outbound"), ("signs", "outbound")],
            "path",
            None,
            "h3 s1 h3h1 s1h1 h3h1s2 s1h1s2",
        ),
        (
            &[("signs", "outbound"), ("holds", "inbound")],
            "path",
            None,
            "s1 h2",
        ),
        (
            &[("signs", "inbound"), ("holds", "any")],
            "path",
            None,
            "h3 h2 h3h1 h2s2 h2s2h1",
        ),
        // `b` by the better edge, of whichever collection.
        (
            &[("signs", "outbound"), ("holds", "outbound")],
            "global",
            None,
            "h3 h3h1 h3h1s2",
        ),
        (
            &[("signs", "any"), ("holds", "any")],
            "path",
            Some(0.65),
            "h3 h2 h2s2",
        ),
    ] {
        let paths = backend.traverse(&start, &opts(edges, unique, least)).await;
        let found: Vec<String> = paths
            .unwrap()
            .iter()
            .map(|path| {
                assert_eq!(path.vertices.len(), path.edges.len() + 1);
                let confidences = path.edges.iter().map(|e| e["confidence"].as_f64().unwrap());
                assert!((path.score - confidences.product::<f64>()).abs() < 1e-12);
                let edges = path.edges.iter().map(|edge| {
                    let signs = edge["in"] == json!(signs);
                    let key = edge["_key"].as_str().unwrap();
                    format!("{}{key}", if signs { "s" } else { "h" })
                });
                edges.collect()
            })
            .collect();
        assert_eq!(found.join(" "), expected, "{edges:?} {unique} {least:?}");
    }

    for refused in [
        &[][..],
        &[("signs", "outbound"), ("signs", "outbound")],
        &[
            ("signs", "outbound"),
            ("holds", "any"),
            ("signs", "inbound"),
        ],
    ] {
        let error = backend.traverse(&start, &opts(refused, "path", None)).await;
        assert!(
            matches!(error, Err(crate::CogniGraphError::ValidationError(_))),
            "{refused:?}"
        );
    }
    // Though no path gets to where it would be followed.
    for missing in [
        &[("signs", "inbound"), ("gone", "outbound")][..],
        &[("gone", "outbound"), ("signs", "inbound")],
    ] {
        let error = backend.traverse(&start, &opts(missing, "path", None)).await;
        assert!(
            matches!(error, Err(crate::CogniGraphError::CollectionNotFound(_))),
            "{missing:?}"
        );
    }

    for name in [&signs, &holds, &docs] {
        backend.drop_collection(name).await.unwrap();
    }
}
