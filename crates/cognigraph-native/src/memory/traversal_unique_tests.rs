//! A traversal that returns each vertex once walks each vertex's edges once
//! and reads only the edges it keeps. An edge that changes while a paged walk
//! is on its way counts as it is when it is read.

use std::sync::atomic::Ordering;

use cognigraph_core::{CollectionType, GraphBackend, TraversalOpts};
use serde_json::{Value, json};

use super::NativeBackend;
use super::adjacency::VISITED;
use super::paged_tests::Database;
use super::paged_traversal_move_tests::{block, id, render, traverse_around, uncached};

fn opts(given: Value) -> TraversalOpts {
    let mut opts = json!({"edges": [{"collection": "e"}], "min_depth": 1, "max_depth": 9,
        "unique_vertices": "global"});
    let given = given.as_object().unwrap().clone();
    opts.as_object_mut().unwrap().extend(given);
    serde_json::from_value(opts).unwrap()
}

fn edges(backend: &NativeBackend, edges: impl IntoIterator<Item = Value>) {
    block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
    for edge in edges {
        backend.create_edge_impl("e", edge).unwrap();
    }
}

#[test]
fn the_work_follows_the_edges_and_not_the_paths() {
    let db = Database::new();
    let backend = uncached(&db);
    // Every one of 20 vertices to every other: 380 edges.
    let pairs = (0..20).flat_map(|a| (0..20).map(move |b| (a, b)));
    let links = pairs.filter(|(a, b)| a != b);
    edges(
        &backend,
        links.map(|(a, b)| json!({"_from": format!("v/{a}"), "_to": format!("v/{b}")})),
    );
    let reads = || {
        let store = backend.require_store().unwrap();
        store.row_reads.load(Ordering::SeqCst)
    };
    // The first walk builds the index.
    backend.traverse_impl("v/0", &opts(json!({}))).unwrap();
    for (direction, visited) in [("outbound", 380), ("inbound", 380), ("any", 760)] {
        let options = opts(json!({"edges": [{"collection": "e", "direction": direction}]}));
        let before = reads();
        VISITED.set(0);
        let paths = backend.traverse_impl("v/0", &options).unwrap();
        assert_eq!(paths.len(), 19, "{direction}");
        assert_eq!(VISITED.get(), visited, "{direction}");
        // One edge per path; the vertices have no documents to read.
        assert_eq!(reads() - before, 19, "{direction}");
    }
}

#[test]
fn an_edge_changed_during_the_walk_counts_as_it_was() {
    let link = |key: &str, from: &str, to: &str, confidence: f64| json!({"_key": key, "_from": from, "_to": to, "confidence": confidence});
    for (label, changed, least, before, after) in [
        (
            "the better edge gets worse",
            link("k1", "v/a", "v/b", 0.1),
            0.0,
            ["v/a -k1- v/b", "v/a -k1- v/b -k2- v/c"],
            vec!["v/a -k0- v/b", "v/a -k0- v/b -k2- v/c"],
        ),
        (
            "the worse edge gets better",
            link("k0", "v/a", "v/b", 1.0),
            0.0,
            ["v/a -k1- v/b", "v/a -k1- v/b -k2- v/c"],
            vec!["v/a -k0- v/b", "v/a -k0- v/b -k2- v/c"],
        ),
        (
            "the better edge moves away and the other is too weak",
            link("k1", "v/x", "v/y", 0.9),
            0.5,
            ["v/a -k1- v/b", "v/a -k1- v/b -k2- v/c"],
            vec![],
        ),
        (
            "the better edge moves away and the other is just strong enough",
            link("k1", "v/x", "v/y", 0.9),
            0.4,
            ["v/a -k1- v/b", "v/a -k1- v/b -k2- v/c"],
            vec!["v/a -k0- v/b", "v/a -k0- v/b -k2- v/c"],
        ),
        (
            "a second hop turns into a first one",
            link("k2", "v/a", "v/c", 0.3),
            0.0,
            ["v/a -k1- v/b", "v/a -k1- v/b -k2- v/c"],
            vec!["v/a -k1- v/b", "v/a -k2- v/c"],
        ),
    ] {
        let db = Database::new();
        let backend = uncached(&db);
        edges(
            &backend,
            [
                link("k0", "v/a", "v/b", 0.4),
                link("k1", "v/a", "v/b", 0.9),
                link("k2", "v/b", "v/c", 0.8),
            ],
        );
        let options = || opts(json!({"min_confidence": least}));
        let found = backend.traverse_impl("v/a", &options()).unwrap();
        assert_eq!(render(&found), before, "{label}, before");
        let found = traverse_around(&backend, "v/a", options(), |backend| {
            let key = changed["_key"].as_str().unwrap();
            block(backend.replace_document("e", key, changed.clone())).unwrap();
        });
        for path in &found {
            let product: f64 = path
                .edges
                .iter()
                .map(|edge| edge["confidence"].as_f64().unwrap())
                .product();
            let score = product * 0.8f64.powi(path.depth as i32);
            assert!((path.score - score).abs() < 1e-12, "{label}");
        }
        assert_eq!(render(&found), before, "{label}, during");
        let found = backend.traverse_impl("v/a", &options()).unwrap();
        assert_eq!(render(&found), after, "{label}, after");
    }
}

/// The size limit counts the documents of the paths that are kept, not of the
/// ones they replaced.
#[test]
fn a_path_that_takes_over_brings_its_own_size() {
    let big = "x".repeat(1 << 20);
    for (first, second, fits) in [
        ("small", big.as_str(), false),
        (big.as_str(), "small", true),
    ] {
        let backend = NativeBackend::new();
        block(backend.ensure_collection("v", CollectionType::Document)).unwrap();
        for (key, text) in [("b", first), ("c", second)] {
            let doc = json!({"_key": key, "text": text});
            backend.create_document_impl("v", doc).unwrap();
        }
        // 80 vertices, each reached over `b` first and better over `c`.
        let link = |key: String, from: &str, to: String, confidence: f64| json!({"_key": key, "_from": from, "_to": to, "confidence": confidence});
        let mut links = vec![
            link("0".into(), "v/a", "v/b".into(), 1.0),
            link("1".into(), "v/a", "v/c".into(), 1.0),
        ];
        for i in 0..80 {
            links.push(link(format!("b{i}"), "v/b", format!("v/{i}"), 0.5));
            links.push(link(format!("c{i}"), "v/c", format!("v/{i}"), 0.9));
        }
        edges(&backend, links);
        let found = backend.traverse_impl("v/a", &opts(json!({"min_depth": 2, "max_depth": 2})));
        match found {
            Ok(paths) => {
                assert!(fits, "80 MiB of documents were returned");
                assert_eq!(paths.len(), 80);
                assert!(paths.iter().all(|path| id(&path.vertices[1]) == "v/c"));
            }
            Err(error) => {
                assert!(!fits, "{error}");
                assert!(error.to_string().contains("more than 64 MiB"), "{error}");
            }
        }
    }
}

#[test]
fn a_loop_is_in_no_path() {
    let db = Database::new();
    let paged = uncached(&db);
    for backend in [&paged, &NativeBackend::new()] {
        edges(
            backend,
            [
                json!({"_key": "k", "_from": "v/a", "_to": "v/b"}),
                json!({"_key": "l", "_from": "v/a", "_to": "v/a"}),
            ],
        );
        for direction in ["outbound", "inbound", "any"] {
            for unique in ["path", "global"] {
                let given = json!({"edges": [{"collection": "e", "direction": direction}],
                    "unique_vertices": unique});
                let paths = backend.traverse_impl("v/a", &opts(given)).unwrap();
                let out = if direction == "inbound" {
                    vec![]
                } else {
                    vec!["v/a -k- v/b"]
                };
                assert_eq!(render(&paths), out, "{direction}, {unique}");
            }
        }
    }
}
