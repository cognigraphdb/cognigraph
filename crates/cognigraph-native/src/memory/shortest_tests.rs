//! What a search for the shortest path looks at and reads: links from the end
//! that has fewer of them, documents only for the path it found, both from
//! one moment, and never more links than allowed.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use cognigraph_core::{BatchOp, CollectionType, GraphBackend, TraversalOpts};
use serde_json::{Value, json};

use super::NativeBackend;
use super::adjacency::VISITED;
use super::paged_tests::Database;
use super::paged_traversal_move_tests::{block, render, traverse_around, uncached};
use super::shortest_links::ALLOWED;

fn to(target: &str, given: Value) -> TraversalOpts {
    let mut opts = json!({"edges": [{"collection": "e"}], "max_depth": 100,
        "target": {"vertex": target}});
    let given = given.as_object().unwrap().clone();
    opts.as_object_mut().unwrap().extend(given);
    serde_json::from_value(opts).unwrap()
}

fn by_score(target: &str) -> TraversalOpts {
    to(
        target,
        json!({"target": {"vertex": target, "prefer": "score"}}),
    )
}

fn link(key: &str, from: &str, to: &str) -> Value {
    json!({"_key": key, "_from": from, "_to": to})
}

fn load(backend: &NativeBackend, edges: impl IntoIterator<Item = Value>) {
    block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
    backend
        .bulk_insert("e", edges.into_iter().collect())
        .unwrap();
}

/// A resident store and a paged one with the same edges.
fn stores(db: &Database, edges: &[Value]) -> [(&'static str, Arc<NativeBackend>); 2] {
    let stores = [
        ("resident", Arc::new(NativeBackend::new())),
        ("paged", uncached(db)),
    ];
    for (_, store) in &stores {
        load(store, edges.to_vec());
    }
    stores
}

/// The path found, and how many links were looked at for it.
fn found(backend: &NativeBackend, start: &str, opts: &TraversalOpts) -> (Vec<String>, usize) {
    VISITED.set(0);
    let paths = backend.traverse_impl(start, opts).unwrap();
    (render(&paths), VISITED.get())
}

#[test]
fn it_looks_at_the_links_of_the_cheaper_end() {
    // One link into a hub, 20,000 out of it to others and one to `b`.
    let mut edges = vec![link("in", "v/a", "v/hub"), link("out", "v/hub", "v/b")];
    edges.extend((0..20_000).map(|n| link(&format!("x{n}"), "v/hub", &format!("v/{n}"))));
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        // The first search builds the index.
        found(&backend, "v/a", &to("v/b", json!({})));
        let reads = || {
            let store = backend.require_store();
            store.map_or(0, |store| store.row_reads.load(Ordering::SeqCst))
        };
        let before = reads();
        let path = vec!["v/a -in- v/hub -out- v/b".to_string()];
        assert_eq!(found(&backend, "v/a", &to("v/b", json!({}))), (path, 2));
        if name == "paged" {
            // The vertices have no documents to read.
            assert_eq!(reads() - before, 2);
        }
        // Against the direction the hub is met from the other side.
        let inbound = json!({"edges": [{"collection": "e", "direction": "inbound"}]});
        let path = vec!["v/b -out- v/hub -in- v/a".to_string()];
        assert_eq!(found(&backend, "v/b", &to("v/a", inbound)), (path, 2));
    }
}

#[test]
fn a_direct_neighbour_of_a_hub_is_found() {
    // More neighbours than a traversal may return.
    let edges: Vec<Value> = (0..10_001)
        .map(|n| link(&format!("k{n:05}"), "v/a", &format!("v/{n}")))
        .collect();
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        for opts in [to("v/9999", json!({"max_depth": 1})), by_score("v/9999")] {
            let (path, _) = found(&backend, "v/a", &opts);
            assert_eq!(path, ["v/a -k09999- v/9999"], "{name}");
        }
    }
}

#[test]
fn twelve_steps_are_found_and_thirteen_are_not_within_twelve() {
    let edges: Vec<Value> = (0..200)
        .map(|n| link(&n.to_string(), &format!("v/{n}"), &format!("v/{}", n + 1)))
        .collect();
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        for prefer in ["steps", "score"] {
            let steps = |target: &str, max: u32| {
                let target = json!({"vertex": target, "prefer": prefer});
                let opts = to("", json!({"max_depth": max, "target": target}));
                let paths = backend.traverse_impl("v/0", &opts).unwrap();
                paths.first().map(|path| path.depth)
            };
            assert_eq!(steps("v/12", 12), Some(12), "{name} by {prefer}");
            assert_eq!(steps("v/13", 12), None, "{name} by {prefer}");
            assert_eq!(steps("v/100", 100), Some(100), "{name} by {prefer}");
            assert_eq!(steps("v/101", 100), None, "{name} by {prefer}");
        }
    }
}

/// Every vertex of one layer to every vertex of the next: 4 + 16 + 16 + 4
/// links, all of them on a shortest path.
fn layers() -> Vec<Value> {
    let layer = |n: usize| -> Vec<String> {
        match n {
            0 => vec!["v/a".into()],
            4 => vec!["v/b".into()],
            _ => (0..4).map(|place| format!("v/{n}{place}")).collect(),
        }
    };
    let mut edges = Vec::new();
    for n in 0..4 {
        for from in layer(n) {
            for to in layer(n + 1) {
                edges.push(link(&format!("k{:02}", edges.len()), &from, &to));
            }
        }
    }
    edges
}

#[test]
fn it_gives_up_before_it_looks_at_too_many_links() {
    let db = Database::new();
    for (name, backend) in stores(&db, &layers()) {
        // How much a search needs, and how many links are a part of it: the
        // others are the lists, one for each vertex it looks up.
        for (opts, needed, links) in [
            (to("v/b", json!({})), 54, 40),
            // All paths are worth the same, so from both ends nearly every
            // link is read before one of them is the best for certain.
            (by_score("v/b"), 110, 79),
        ] {
            ALLOWED.set(Some(needed));
            let (path, visited) = found(&backend, "v/a", &opts);
            assert_eq!(path.len(), 1, "{name}");
            assert_eq!(visited, links, "{name}");

            ALLOWED.set(Some(needed - 1));
            VISITED.set(0);
            let refused = backend.traverse_impl("v/a", &opts).unwrap_err();
            assert!(
                refused
                    .to_string()
                    .contains("the search for a path from `v/a` to `v/b`"),
                "{refused}"
            );
            assert!(VISITED.get() <= links, "{name}: {}", VISITED.get());
            ALLOWED.set(None);
        }
    }
}

/// Whether a search within `allowed` answers, and with how many paths.
fn within(allowed: usize, backend: &NativeBackend, opts: &TraversalOpts) -> Option<usize> {
    ALLOWED.set(Some(allowed));
    let paths = backend.traverse_impl("v/a", opts);
    ALLOWED.set(None);
    paths.ok().map(|paths| paths.len())
}

#[test]
fn every_list_of_links_counts_as_a_link() {
    // Each of the ten neighbours is looked up in every collection.
    let edges: Vec<Value> = (0..10)
        .map(|n| link(&n.to_string(), "v/a", &format!("v/{n}")))
        .chain((0..30).map(|n| link(&format!("b{n}"), &format!("w/{n}"), "v/b")))
        .collect();
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        let others: Vec<String> = (0..9).map(|n| format!("other{n}")).collect();
        for other in &others {
            block(backend.ensure_collection(other, CollectionType::Edge)).unwrap();
        }
        for prefer in ["steps", "score"] {
            let opts = |collections: usize, direction: &str, max_depth: u32| {
                let names = ["e"].into_iter().chain(others.iter().map(String::as_str));
                let edges = names.take(collections);
                let edges = edges.map(|name| json!({"collection": name, "direction": direction}));
                let edges: Vec<Value> = edges.collect();
                to(
                    "v/b",
                    json!({"edges": edges, "max_depth": max_depth,
                    "target": {"vertex": "v/b", "prefer": prefer}}),
                )
            };
            let label = format!("{name} by {prefer}");
            assert_eq!(
                within(40, &backend, &opts(1, "outbound", 100)),
                Some(0),
                "{label}"
            );
            assert_eq!(
                within(40, &backend, &opts(10, "outbound", 100)),
                None,
                "{label}"
            );
            assert_eq!(
                within(140, &backend, &opts(10, "outbound", 100)),
                Some(0),
                "{label}"
            );
            assert_eq!(
                within(140, &backend, &opts(10, "any", 100)),
                None,
                "{label}"
            );
            // Where the path has to end, nothing is looked up any more.
            assert_eq!(
                within(60, &backend, &opts(10, "outbound", 1)),
                Some(0),
                "{label}"
            );
        }
    }
}

#[test]
fn of_the_ways_to_a_vertex_only_the_best_is_followed() {
    // Ten ways from `a` to `m`, each better than the one before, twenty links
    // out of `m`, and one of them leads on to `b`.
    let edge = |key: String, from: &str, to: &str, confidence: f64| json!({"_key": key, "_from": from, "_to": to, "confidence": confidence});
    let edges: Vec<Value> = (0..10)
        .map(|n| edge(format!("m{n}"), "v/a", "v/m", 0.5 + f64::from(n) / 20.0))
        .chain((0..20).map(|n| edge(format!("x{n}"), "v/m", &format!("v/{n}"), 1.0)))
        .chain([edge("last".into(), "v/0", "v/b", 1.0)])
        .collect();
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        let opts = by_score("v/b");
        let paths = backend.traverse_impl("v/a", &opts).unwrap();
        assert_eq!(paths.len(), 1, "{name}");
        assert_eq!(paths[0].edges[0]["_key"], json!("m9"), "{name}");
        let looked_at = found(&backend, "v/a", &opts).1;
        // Followed for each of its ten ways, `m` alone would take 200.
        assert!(looked_at < 100, "{name}: {looked_at}");
    }
}

#[test]
fn nothing_is_looked_up_behind_a_target_that_was_found() {
    // Two hubs, one a direct neighbour of the other.
    let edges: Vec<Value> = (0..30)
        .flat_map(|n| {
            let (out, into) = (format!("v/{n}"), format!("w/{n}"));
            [
                link(&format!("a{n}"), "v/a", &out),
                link(&format!("b{n}"), &into, "v/b"),
            ]
        })
        .chain([link("direct", "v/a", "v/b")])
        .collect();
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        let others = ["f", "g", "h"];
        for other in others {
            block(backend.ensure_collection(other, CollectionType::Edge)).unwrap();
        }
        let names = ["e"].into_iter().chain(others);
        let edges = names.map(|name| json!({"collection": name, "direction": "any"}));
        let opts = to("v/b", json!({"edges": edges.collect::<Vec<_>>()}));
        // Eight lists for each end, and the links of one of them.
        assert_eq!(within(16 + 31, &backend, &opts), Some(1), "{name}");
    }
}

#[test]
fn a_target_that_cannot_be_reached_is_no_matter_of_limits() {
    // `a` leads to a thousand links, and nothing but `x` leads to `b`.
    let edges: Vec<Value> = (0..1_000)
        .map(|n| link(&n.to_string(), "v/a", &format!("v/{n}")))
        .chain([link("x", "v/x", "v/b")])
        .collect();
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        for target in ["v/b", "v/x", "v/nowhere"] {
            for opts in [to(target, json!({})), by_score(target)] {
                assert_eq!(within(20, &backend, &opts), Some(0), "{name} to {target}");
            }
        }
    }
}

#[test]
fn a_branch_that_cannot_win_is_not_followed() {
    // `b` is one strong link away, and behind `m` there is a hub.
    let mut edges = vec![
        link("near", "v/a", "v/b"),
        json!({"_key": "weak", "_from": "v/a", "_to": "v/m", "confidence": 0.9}),
    ];
    edges.extend((0..500).map(|n| link(&format!("x{n}"), "v/m", &format!("v/{n}"))));
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        let path = vec!["v/a -near- v/b".to_string()];
        let opts = by_score("v/b");
        // The one link into `b` is all there is.
        assert_eq!(found(&backend, "v/a", &opts), (path, 1), "{name}");
    }
}

#[test]
fn a_branch_worth_less_than_the_shortest_path_is_not_followed() {
    // The hub comes first and before any path to `b` is known by its score.
    let mut edges = vec![
        json!({"_key": "1", "_from": "v/a", "_to": "v/hub", "confidence": 0.1}),
        link("2", "v/a", "v/m"),
        link("3", "v/m", "v/b"),
    ];
    edges.extend((0..500).map(|n| link(&format!("x{n}"), "v/hub", &format!("v/{n}"))));
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        let (path, visited) = found(&backend, "v/a", &by_score("v/b"));
        assert_eq!(path, ["v/a -2- v/m -3- v/b"], "{name}");
        assert!(visited < 10, "{name}: {visited}");
    }
}

#[test]
fn an_edge_without_an_end_is_not_followed() {
    // An edge collection refuses such an edge; other documents may be used as
    // edges too.
    let db = Database::new();
    for (name, backend) in [
        ("resident", Arc::new(NativeBackend::new())),
        ("paged", uncached(&db)),
    ] {
        block(backend.ensure_collection("e", CollectionType::Document)).unwrap();
        for edge in [
            link("k9", "v/m", "v/b"),
            link("k8", "v/a", "v/m"),
            json!({"_key": "k1", "_from": "v/a"}),
            json!({"_key": "k2", "_to": "v/b"}),
            json!({"_key": "k3"}),
        ] {
            block(backend.create_document("e", edge)).unwrap();
        }
        let any = json!({"edges": [{"collection": "e", "direction": "any"}]});
        for opts in [to("v/b", json!({})), to("v/b", any), by_score("v/b")] {
            let (path, _) = found(&backend, "v/a", &opts);
            assert_eq!(path, ["v/a -k8- v/m -k9- v/b"], "{name}");
        }
    }
}

#[test]
fn a_path_shows_one_moment() {
    let put = |key: &str, from: &str, to: &str| BatchOp::Replace {
        collection: "e".into(),
        key: key.into(),
        doc: link(key, from, to),
    };
    for opts in [to("v/b", json!({})), by_score("v/b")] {
        let db = Database::new();
        let backend = uncached(&db);
        load(
            &backend,
            [link("k1", "v/a", "v/m"), link("k2", "v/m", "v/b")],
        );
        let before = ["v/a -k1- v/m -k2- v/b"];
        let after = ["v/a -k1- v/n -k2- v/b"];
        // With the index built before and by the search itself.
        for warm in [false, true] {
            if warm {
                assert_eq!(found(&backend, "v/a", &opts).0, before);
            }
            let during = traverse_around(&backend, "v/a", opts.clone(), |backend| {
                let moved = vec![put("k1", "v/a", "v/n"), put("k2", "v/n", "v/b")];
                block(backend.execute_batch(moved)).unwrap();
            });
            assert_eq!(render(&during), before, "warm {warm}");
            assert_eq!(found(&backend, "v/a", &opts).0, after, "warm {warm}");
            let back = vec![put("k1", "v/a", "v/m"), put("k2", "v/m", "v/b")];
            block(backend.execute_batch(back)).unwrap();
        }
    }
}

#[test]
fn a_path_with_too_large_documents_is_refused() {
    let backend = NativeBackend::new();
    load(
        &backend,
        [link("k1", "v/a", "v/m"), link("k2", "v/m", "v/b")],
    );
    block(backend.ensure_collection("v", CollectionType::Document)).unwrap();
    // Beside the path it does not count, on the path it does.
    let large = |key: &str| json!({"_key": key, "text": "x".repeat(64 << 20)});
    block(backend.create_document("v", large("other"))).unwrap();
    assert_eq!(found(&backend, "v/a", &to("v/b", json!({}))).0.len(), 1);
    block(backend.create_document("v", large("m"))).unwrap();
    let refused = backend
        .traverse_impl("v/a", &to("v/b", json!({})))
        .unwrap_err();
    assert!(refused.to_string().contains("64 MiB"), "{refused}");
}
