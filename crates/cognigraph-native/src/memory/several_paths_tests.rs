//! What a search for several paths reads: the links around both ends once, and
//! no more than allowed, however many paths are chosen from them.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use cognigraph_core::{CollectionType, GraphBackend, TraversalOpts};
use serde_json::{Value, json};

use super::NativeBackend;
use super::adjacency::VISITED;
use super::paged_tests::Database;
use super::paged_traversal_move_tests::{block, render, uncached};
use super::shortest_links::ALLOWED;

pub(super) fn best(k: usize, prefer: &str) -> TraversalOpts {
    let target = json!({"vertex": "v/b", "prefer": prefer, "k": k});
    let opts = json!({"edges": [{"collection": "e"}], "max_depth": 100, "target": target});
    serde_json::from_value(opts).unwrap()
}

pub(super) fn link(key: &str, from: &str, to: &str, confidence: f64) -> Value {
    json!({"_key": key, "_from": from, "_to": to, "confidence": confidence})
}

pub(super) fn stores(db: &Database, edges: &[Value]) -> [(&'static str, Arc<NativeBackend>); 2] {
    let stores = [
        ("resident", Arc::new(NativeBackend::new())),
        ("paged", uncached(db)),
    ];
    for (_, store) in &stores {
        block(store.ensure_collection("e", CollectionType::Edge)).unwrap();
        store.bulk_insert("e", edges.to_vec()).unwrap();
    }
    stores
}

/// The paths from `v/a`, and how many links were read for them.
pub(super) fn found(backend: &NativeBackend, opts: &TraversalOpts) -> (Vec<String>, usize) {
    VISITED.set(0);
    let paths = backend.traverse_impl("v/a", opts).unwrap();
    // One by one, to keep their order.
    let paths = paths.iter().map(std::slice::from_ref).flat_map(render);
    (paths.collect(), VISITED.get())
}

/// All scores are 1, so only the number of edges tells that nothing better
/// comes. Without it the search would read both hubs.
#[test]
fn equal_scores_do_not_read_the_whole_graph() {
    let mut edges = Vec::new();
    for (key, from, to) in [
        ("1", "a", "m"),
        ("2", "m", "b"),
        ("3", "a", "x1"),
        ("4", "y1", "b"),
    ] {
        edges.push(link(key, &format!("v/{from}"), &format!("v/{to}"), 1.0));
    }
    for n in 1..5 {
        edges.push(link(
            &format!("x{n}"),
            &format!("v/x{n}"),
            &format!("v/x{}", n + 1),
            1.0,
        ));
        edges.push(link(
            &format!("y{n}"),
            &format!("v/y{}", n + 1),
            &format!("v/y{n}"),
            1.0,
        ));
    }
    for n in 0..1_000 {
        edges.push(link(&format!("h{n}"), "v/x5", &format!("v/h{n}"), 1.0));
        edges.push(link(&format!("i{n}"), &format!("v/i{n}"), "v/y5", 1.0));
    }
    let mut opts = best(1, "score");
    opts.path_decay = 1.0;
    let db = Database::new();
    for (mode, store) in stores(&db, &edges) {
        let (paths, read) = found(&store, &opts);
        assert_eq!(paths, ["v/a -1- v/m -2- v/b"], "{mode}");
        assert!(read < 20, "{mode}: {read}");
    }
}

/// Two ways from `v/a` to `v/b`, and three hubs that lead nowhere: one on a
/// way, and one behind each end where no path comes along.
#[test]
fn no_path_goes_on_from_the_other_end() {
    let mut edges = vec![
        link("1", "v/a", "v/m", 1.0),
        link("2", "v/m", "v/b", 1.0),
        link("3", "v/a", "v/n", 0.9),
        link("4", "v/n", "v/b", 0.9),
    ];
    for n in 0..5_000 {
        edges.push(link(&format!("m{n}"), "v/m", &format!("v/m{n}"), 1.0));
        edges.push(link(&format!("b{n}"), "v/b", &format!("v/b{n}"), 1.0));
        edges.push(link(&format!("a{n}"), &format!("v/a{n}"), "v/a", 1.0));
    }
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        for prefer in ["steps", "score"] {
            let (paths, read) = found(&backend, &best(9, prefer));
            let wanted = ["v/a -1- v/m -2- v/b", "v/a -3- v/n -4- v/b"];
            assert_eq!(paths, wanted, "{name} by {prefer}");
            assert!(read <= 8, "{name} by {prefer}: {read}");
        }
    }
}

/// Every vertex of one layer to every vertex of the next: 64 paths over the
/// same 40 links.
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
                edges.push(link(&format!("k{:02}", edges.len()), &from, &to, 1.0));
            }
        }
    }
    edges
}

#[test]
fn more_paths_are_chosen_from_the_same_links() {
    let db = Database::new();
    for (name, backend) in stores(&db, &layers()) {
        for (k, paths) in [(1, 1), (10, 10), (64, 64), (100, 64)] {
            let (found, read) = found(&backend, &best(k, "steps"));
            assert_eq!(found.len(), paths, "{name}");
            let distinct: std::collections::HashSet<_> = found.iter().collect();
            assert_eq!(distinct.len(), paths, "{name}");
            // For all there are, the links into the last layer are read from
            // the other end as well.
            assert!(read <= 80, "{name}, {k} paths: {read}");
        }
    }
}

#[test]
fn links_followed_again_count_a_little() {
    let within = |allowed: usize, backend: &NativeBackend, k: usize| {
        ALLOWED.set(Some(allowed));
        let paths = backend.traverse_impl("v/a", &best(k, "steps"));
        ALLOWED.set(None);
        paths
            .map(|paths| paths.len())
            .map_err(|error| error.to_string())
    };
    let db = Database::new();
    for (name, backend) in stores(&db, &layers()) {
        // Reading takes 54, 40 links and the lists they are in.
        assert_eq!(within(54, &backend, 1), Ok(1), "{name}");
        let refused = within(54, &backend, 64).unwrap_err();
        assert!(refused.contains("ask for fewer paths"), "{name}: {refused}");
        // The 63 other paths follow some hundred links again, not as much.
        assert_eq!(within(200, &backend, 64), Ok(64), "{name}");
    }
}

#[test]
fn a_document_on_several_paths_is_read_once() {
    let edges = [
        link("1", "v/a", "v/m", 1.0),
        link("2", "v/a", "v/m", 1.0),
        link("3", "v/a", "v/m", 1.0),
        link("4", "v/m", "v/b", 1.0),
    ];
    let db = Database::new();
    let [_, (_, paged)] = stores(&db, &edges);
    block(paged.ensure_collection("v", CollectionType::Document)).unwrap();
    for key in ["a", "m", "b"] {
        block(paged.create_document("v", json!({"_key": key}))).unwrap();
    }
    // The first search builds the index.
    found(&paged, &best(3, "steps"));
    let reads = || {
        let store = paged.require_store().unwrap();
        store.row_reads.load(Ordering::SeqCst)
    };
    let before = reads();
    assert_eq!(found(&paged, &best(3, "steps")).0.len(), 3);
    assert_eq!(reads() - before, 4 + 3);
}

#[test]
fn the_documents_of_all_paths_together_are_limited() {
    let edges = [
        link("1", "v/a", "v/m", 1.0),
        link("2", "v/a", "v/m", 1.0),
        link("3", "v/a", "v/m", 1.0),
        link("4", "v/m", "v/b", 1.0),
    ];
    let backend = NativeBackend::new();
    block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
    backend.bulk_insert("e", edges.to_vec()).unwrap();
    block(backend.ensure_collection("v", CollectionType::Document)).unwrap();
    let large = json!({"_key": "m", "text": "x".repeat(30 << 20)});
    block(backend.create_document("v", large)).unwrap();
    assert_eq!(
        backend
            .traverse_impl("v/a", &best(2, "steps"))
            .unwrap()
            .len(),
        2
    );
    let refused = backend.traverse_impl("v/a", &best(3, "steps")).unwrap_err();
    let refused = refused.to_string();
    assert!(refused.contains("64 MiB"), "{refused}");
    assert!(refused.contains("ask for fewer paths"), "{refused}");
}

/// The only ways into `b` count as nothing, and much can be reached from `a`.
/// A score of 0 cannot get worse, so the shortest of these paths are found
/// without reading all that.
#[test]
fn paths_of_score_zero_do_not_read_the_whole_graph() {
    let mut edges = vec![
        link("a1", "v/a", "v/0", 1.0),
        link("z1", "v/0", "v/b", 0.0),
        link("z2", "v/1", "v/b", 0.0),
        link("z3", "v/3", "v/b", -1.0),
    ];
    // A tree: `n` leads to `2n + 1` and `2n + 2`.
    for n in 0..5_000 {
        for next in [2 * n + 1, 2 * n + 2] {
            let ends = (format!("v/{n}"), format!("v/{next}"));
            edges.push(link(&format!("t{next:05}"), &ends.0, &ends.1, 0.9));
        }
    }
    let db = Database::new();
    for (name, backend) in stores(&db, &edges) {
        let shortest = "v/a -a1- v/0 -z1- v/b";
        let next = "v/a -a1- v/0 -t00001- v/1 -z2- v/b";
        for (k, wanted) in [(1, vec![shortest]), (2, vec![shortest, next])] {
            let (paths, read) = found(&backend, &best(k, "score"));
            assert_eq!(paths, wanted, "{name}");
            assert!(read < 40, "{name}: {read}");
        }
        // One way that counts comes before all of them.
        let better = link("y", "v/9", "v/b", 0.1);
        block(backend.create_edge("e", better)).unwrap();
        let (paths, _) = found(&backend, &best(2, "score"));
        assert_eq!(paths.len(), 2, "{name}");
        assert!(paths[0].ends_with("v/9 -y- v/b"), "{name}: {paths:?}");
        assert_eq!(paths[1], shortest, "{name}");
    }
}
