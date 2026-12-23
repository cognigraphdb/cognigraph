//! A paged traversal follows the adjacency index it took when it started and
//! reads each edge afterwards. An edge moved in between is read with its new
//! endpoints; a step is returned only when the edge it reads connects the
//! step's vertices in the requested direction. In any direction a self-loop
//! is listed as both outbound and inbound at its vertex; moved away, it is
//! still one edge and gives one step.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use cognigraph_core::{CollectionType, Direction, GraphBackend, TraversalOpts, TraversalPath};
use serde_json::{Value, json};

use super::NativeBackend;
use super::paged_tests::{Database, Pause, PausePoint};

pub(super) fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

/// A paged store without a document cache, so every edge read goes to the
/// store, as with the cache disabled.
pub(super) fn uncached(db: &Database) -> Arc<NativeBackend> {
    Arc::new(db.open_with_cache(0))
}

fn edge(backend: &NativeBackend, key: &str, from: &str, to: &str) {
    backend
        .create_edge_impl("e", json!({"_key": key, "_from": from, "_to": to}))
        .unwrap();
}

/// Give edge `key` new endpoints.
fn move_edge(backend: &NativeBackend, key: &str, from: &str, to: &str) {
    block(backend.replace_document("e", key, json!({"_from": from, "_to": to}))).unwrap();
}

fn opts(direction: Direction, max_depth: u32) -> TraversalOpts {
    let direction = match direction {
        Direction::Outbound => "outbound",
        Direction::Inbound => "inbound",
        Direction::Any => "any",
    };
    serde_json::from_value(
        json!({"edges": [{"collection": "e", "direction": direction}], "min_depth": 1, "max_depth": max_depth}),
    )
    .unwrap()
}

pub(super) fn id(doc: &Value) -> &str {
    doc["_id"].as_str().unwrap()
}

/// Each path as `vertex -[edge key]-> vertex ...`, sorted.
pub(super) fn render(paths: &[TraversalPath]) -> Vec<String> {
    let mut rendered: Vec<String> = paths
        .iter()
        .map(|path| {
            let mut text = id(&path.vertices[0]).to_string();
            for (edge, vertex) in path.edges.iter().zip(&path.vertices[1..]) {
                text.push_str(&format!(
                    " -{}- {}",
                    edge["_key"].as_str().unwrap(),
                    id(vertex)
                ));
            }
            text
        })
        .collect();
    rendered.sort();
    rendered
}

/// A step whose edge does not connect its two vertices in `direction`.
fn broken_step(paths: &[TraversalPath], direction: Direction, label: &str) -> Option<String> {
    for path in paths {
        for (step, edge) in path.edges.iter().enumerate() {
            let (here, next) = (id(&path.vertices[step]), id(&path.vertices[step + 1]));
            let (from, to) = (
                edge["_from"].as_str().unwrap(),
                edge["_to"].as_str().unwrap(),
            );
            let connects = match direction {
                Direction::Outbound => from == here && to == next,
                Direction::Inbound => to == here && from == next,
                Direction::Any => (from == here && to == next) || (to == here && from == next),
            };
            if !connects {
                return Some(format!(
                    "{label}: step {here} -> {next} returned with edge {from} -> {to}: {:?}",
                    render(paths)
                ));
            }
        }
    }
    None
}

/// Runs a traversal on another thread, pauses it after it took the
/// adjacency index and before it read an edge, runs `write`, then lets it
/// finish.
pub(super) fn traverse_around(
    backend: &Arc<NativeBackend>,
    start: &str,
    opts: TraversalOpts,
    write: impl FnOnce(&NativeBackend),
) -> Vec<TraversalPath> {
    let (arrived_tx, arrived_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    *backend.paged_pause.lock().unwrap() = Some(Pause {
        point: PausePoint::TraversalEdges,
        arrived: arrived_tx,
        resume: resume_rx,
    });
    let walker = backend.clone();
    let start = start.to_string();
    let walk = std::thread::spawn(move || walker.traverse_impl(&start, &opts).unwrap());
    arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    write(backend);
    resume_tx.send(()).unwrap();
    walk.join().unwrap()
}

struct Case {
    label: &'static str,
    edges: &'static [(&'static str, &'static str, &'static str)],
    start: &'static str,
    direction: Direction,
    max_depth: u32,
    moved: (&'static str, &'static str, &'static str),
    before: &'static [&'static str],
    during: &'static [&'static str],
    after: &'static [&'static str],
}

const CASES: &[Case] = &[
    Case {
        label: "outbound",
        edges: &[("k0", "v/a", "v/b"), ("k1", "v/a", "v/b")],
        start: "v/a",
        direction: Direction::Outbound,
        max_depth: 1,
        moved: ("k1", "v/c", "v/d"),
        before: &["v/a -k0- v/b", "v/a -k1- v/b"],
        during: &["v/a -k0- v/b"],
        after: &["v/a -k0- v/b"],
    },
    Case {
        label: "inbound",
        edges: &[("k0", "v/a", "v/b"), ("k1", "v/a", "v/b")],
        start: "v/b",
        direction: Direction::Inbound,
        max_depth: 1,
        moved: ("k1", "v/c", "v/d"),
        before: &["v/b -k0- v/a", "v/b -k1- v/a"],
        during: &["v/b -k0- v/a"],
        after: &["v/b -k0- v/a"],
    },
    Case {
        label: "any direction",
        edges: &[("k0", "v/a", "v/b"), ("k1", "v/a", "v/b")],
        start: "v/a",
        direction: Direction::Any,
        max_depth: 1,
        moved: ("k1", "v/c", "v/d"),
        before: &["v/a -k0- v/b", "v/a -k1- v/b"],
        during: &["v/a -k0- v/b"],
        after: &["v/a -k0- v/b"],
    },
    Case {
        label: "reversed, outbound",
        edges: &[("k0", "v/a", "v/b"), ("k1", "v/a", "v/b")],
        start: "v/a",
        direction: Direction::Outbound,
        max_depth: 1,
        moved: ("k1", "v/b", "v/a"),
        before: &["v/a -k0- v/b", "v/a -k1- v/b"],
        during: &["v/a -k0- v/b"],
        after: &["v/a -k0- v/b"],
    },
    Case {
        label: "reversed, any direction",
        edges: &[("k0", "v/a", "v/b"), ("k1", "v/a", "v/b")],
        start: "v/a",
        direction: Direction::Any,
        max_depth: 1,
        moved: ("k1", "v/b", "v/a"),
        before: &["v/a -k0- v/b", "v/a -k1- v/b"],
        during: &["v/a -k0- v/b", "v/a -k1- v/b"],
        after: &["v/a -k0- v/b", "v/a -k1- v/b"],
    },
    Case {
        label: "self-loop, outbound",
        edges: &[("k0", "v/a", "v/b"), ("k1", "v/a", "v/a")],
        start: "v/a",
        direction: Direction::Outbound,
        max_depth: 1,
        moved: ("k1", "v/c", "v/c"),
        before: &["v/a -k0- v/b"],
        during: &["v/a -k0- v/b"],
        after: &["v/a -k0- v/b"],
    },
    Case {
        label: "into a self-loop, any direction",
        edges: &[("k0", "v/a", "v/b"), ("k1", "v/a", "v/e")],
        start: "v/a",
        direction: Direction::Any,
        max_depth: 1,
        moved: ("k1", "v/c", "v/c"),
        before: &["v/a -k0- v/b", "v/a -k1- v/e"],
        during: &["v/a -k0- v/b"],
        after: &["v/a -k0- v/b"],
    },
    Case {
        label: "self-loop moved outbound, any direction",
        edges: &[("k0", "v/a", "v/b"), ("z", "v/a", "v/a")],
        start: "v/a",
        direction: Direction::Any,
        max_depth: 1,
        moved: ("z", "v/a", "v/d"),
        before: &["v/a -k0- v/b"],
        during: &["v/a -k0- v/b", "v/a -z- v/d"],
        after: &["v/a -k0- v/b", "v/a -z- v/d"],
    },
    Case {
        label: "self-loop moved inbound, any direction",
        edges: &[("k0", "v/a", "v/b"), ("z", "v/a", "v/a")],
        start: "v/a",
        direction: Direction::Any,
        max_depth: 1,
        moved: ("z", "v/d", "v/a"),
        before: &["v/a -k0- v/b"],
        during: &["v/a -k0- v/b", "v/a -z- v/d"],
        after: &["v/a -k0- v/b", "v/a -z- v/d"],
    },
    Case {
        label: "self-loop at the second hop moved, any direction",
        edges: &[("k0", "v/a", "v/b"), ("z", "v/b", "v/b")],
        start: "v/a",
        direction: Direction::Any,
        max_depth: 2,
        moved: ("z", "v/b", "v/d"),
        before: &["v/a -k0- v/b"],
        during: &["v/a -k0- v/b", "v/a -k0- v/b -z- v/d"],
        after: &["v/a -k0- v/b", "v/a -k0- v/b -z- v/d"],
    },
    Case {
        label: "self-loop moved beside parallel edges, any direction",
        edges: &[
            ("k0", "v/a", "v/b"),
            ("k1", "v/a", "v/b"),
            ("k2", "v/b", "v/a"),
            ("z", "v/a", "v/a"),
        ],
        start: "v/a",
        direction: Direction::Any,
        max_depth: 1,
        moved: ("z", "v/a", "v/b"),
        before: &["v/a -k0- v/b", "v/a -k1- v/b", "v/a -k2- v/b"],
        during: &[
            "v/a -k0- v/b",
            "v/a -k1- v/b",
            "v/a -k2- v/b",
            "v/a -z- v/b",
        ],
        after: &[
            "v/a -k0- v/b",
            "v/a -k1- v/b",
            "v/a -k2- v/b",
            "v/a -z- v/b",
        ],
    },
    Case {
        label: "self-loop moved, outbound",
        edges: &[("k0", "v/a", "v/b"), ("z", "v/a", "v/a")],
        start: "v/a",
        direction: Direction::Outbound,
        max_depth: 1,
        moved: ("z", "v/a", "v/d"),
        before: &["v/a -k0- v/b"],
        during: &["v/a -k0- v/b", "v/a -z- v/d"],
        after: &["v/a -k0- v/b", "v/a -z- v/d"],
    },
    Case {
        label: "self-loop kept, parallel edge moved, any direction",
        edges: &[
            ("k0", "v/a", "v/b"),
            ("k1", "v/a", "v/b"),
            ("z", "v/a", "v/a"),
        ],
        start: "v/a",
        direction: Direction::Any,
        max_depth: 1,
        moved: ("k1", "v/b", "v/a"),
        before: &["v/a -k0- v/b", "v/a -k1- v/b"],
        during: &["v/a -k0- v/b", "v/a -k1- v/b"],
        after: &["v/a -k0- v/b", "v/a -k1- v/b"],
    },
    Case {
        label: "second hop",
        edges: &[("k0", "v/a", "v/b"), ("k1", "v/b", "v/e")],
        start: "v/a",
        direction: Direction::Outbound,
        max_depth: 2,
        moved: ("k1", "v/c", "v/f"),
        before: &["v/a -k0- v/b", "v/a -k0- v/b -k1- v/e"],
        during: &["v/a -k0- v/b"],
        after: &["v/a -k0- v/b"],
    },
    Case {
        label: "second hop, inbound",
        edges: &[("k0", "v/a", "v/b"), ("k1", "v/b", "v/e")],
        start: "v/e",
        direction: Direction::Inbound,
        max_depth: 2,
        moved: ("k0", "v/c", "v/f"),
        before: &["v/e -k1- v/b", "v/e -k1- v/b -k0- v/a"],
        during: &["v/e -k1- v/b"],
        after: &["v/e -k1- v/b"],
    },
];

#[test]
fn a_step_is_returned_only_over_an_edge_that_connects_its_vertices() {
    let mut failures = Vec::new();
    for case in CASES {
        let db = Database::new();
        let backend = uncached(&db);
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        for (key, from, to) in case.edges {
            edge(&backend, key, from, to);
        }
        let opts = || opts(case.direction, case.max_depth);
        // Warm: the adjacency index is built before the paused walk.
        let before = backend.traverse_impl(case.start, &opts()).unwrap();
        assert_eq!(render(&before), case.before, "{} before", case.label);
        let (key, from, to) = case.moved;
        let during = traverse_around(&backend, case.start, opts(), |backend| {
            move_edge(backend, key, from, to)
        });
        failures.extend(broken_step(&during, case.direction, case.label));
        if render(&during) != case.during {
            failures.push(format!(
                "{} during the move: {:?}",
                case.label,
                render(&during)
            ));
        }
        let after = backend.traverse_impl(case.start, &opts()).unwrap();
        failures.extend(broken_step(&after, case.direction, case.label));
        assert_eq!(render(&after), case.after, "{} after the move", case.label);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn traversal_filters_before_reading_edges() {
    let db = Database::new();
    let backend = uncached(&db);
    block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
    edge(&backend, "self", "v/a", "v/a");
    edge(&backend, "good", "v/a", "v/b");
    backend
        .create_edge_impl(
            "e",
            json!({"_key":"low","_from":"v/a","_to":"v/c","confidence":0.1}),
        )
        .unwrap();
    let mut options = opts(Direction::Any, 1);
    options.min_confidence = Some(0.5);
    let reads = || {
        backend
            .require_store()
            .unwrap()
            .row_reads
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    let before = reads();
    let paths = backend.traverse_impl("v/a", &options).unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].edges[0]["_key"], "good");
    assert_eq!(reads() - before, 1);
}

#[test]
fn paged_hits_share_the_fill_but_owned_reads_are_isolated() {
    let db = Database::new();
    {
        let backend = db.open();
        block(backend.ensure_collection("v", CollectionType::Document)).unwrap();
        backend
            .create_document_impl("v", json!({"_key":"a","nested":{"x":1}}))
            .unwrap();
    }
    let backend = db.open_with_cache(4096);
    let read = || backend.fetch_paged("v", "a").unwrap().unwrap();
    let first = read();
    assert!(Arc::ptr_eq(&first, &read()));
    let mut owned = backend.get_document_impl("v", "a").unwrap().unwrap();
    owned["nested"]["x"] = json!(2);
    assert_eq!(read()["nested"]["x"], 1);
}
#[test]
fn no_evidence_reads_for_dead_ends_below_minimum_depth() {
    let db = Database::new();
    let backend = uncached(&db);
    block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
    edge(&backend, "one", "v/a", "v/b");
    let mut options = opts(Direction::Outbound, 2);
    options.min_depth = 2;
    let reads = || {
        backend
            .require_store()
            .unwrap()
            .row_reads
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    let before = reads();
    assert!(backend.traverse_impl("v/a", &options).unwrap().is_empty());
    assert_eq!(reads(), before);
}

#[test]
fn traversal_checks_rows_between_commit_and_publication() {
    for budget in [0, 4096] {
        for direction in [Direction::Outbound, Direction::Inbound, Direction::Any] {
            for lower in [false, true] {
                let db = Database::new();
                let backend = Arc::new(db.open_with_cache(budget));
                block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
                edge(&backend, "x", "v/a", "v/b");
                edge(&backend, "y", "v/b", "v/c");
                let (start, key, from, to) = match direction {
                    Direction::Inbound => ("v/c", "x", "v/a", "v/b"),
                    _ => ("v/a", "y", "v/b", "v/c"),
                };
                let mut options = opts(direction, 2);
                options.min_depth = 2;
                options.min_confidence = Some(0.5);
                // Warm the projection, then force a miss even with caching enabled.
                backend.adjacency_index("e").unwrap();
                backend.cache_remove("e", key);
                let (arrived, receive) = mpsc::channel();
                let (release, resume) = mpsc::channel();
                *backend.paged_pause.lock().unwrap() = Some(Pause {
                    point: PausePoint::Committed,
                    arrived,
                    resume,
                });
                let writer = backend.clone();
                let handle = std::thread::spawn(move || {
                    if lower {
                        block(writer.replace_document(
                            "e",
                            key,
                            json!({"_from":from,"_to":to,"confidence":0.1}),
                        ))
                        .unwrap();
                    } else {
                        move_edge(&writer, key, "v/d", "v/e");
                    }
                });
                receive.recv_timeout(Duration::from_secs(10)).unwrap();
                let during = backend.traverse_impl(start, &options).unwrap();
                release.send(()).unwrap();
                handle.join().unwrap();
                assert!(
                    during.is_empty(),
                    "{direction:?} lower={lower} {:?}",
                    render(&during)
                );
                assert!(backend.traverse_impl(start, &options).unwrap().is_empty());
            }
        }
    }
}

#[test]
fn one_way_walk_skips_the_opposite_adjacency_list() {
    let db = Database::new();
    let backend = uncached(&db);
    block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
    for i in 0..50 {
        edge(&backend, &format!("key{i}"), "v/a", "v/b");
    }
    for (direction, start, expected) in [
        (Direction::Outbound, "v/b", 0),
        (Direction::Inbound, "v/a", 0),
        (Direction::Any, "v/b", 50 + 50 * 50),
    ] {
        super::derived::VISITED.set(0);
        backend.traverse_impl(start, &opts(direction, 2)).unwrap();
        assert_eq!(super::derived::VISITED.get(), expected);
    }
}

#[test]
fn unrelated_commit_keeps_projected_rejections_and_dead_ends_lazy() {
    let db = Database::new();
    let backend = uncached(&db);
    block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
    block(backend.ensure_collection("docs", CollectionType::Document)).unwrap();
    for i in 0..15 {
        backend
            .create_edge_impl(
                "e",
                json!({
                    "_key":format!("edge{i}"), "_from":"v/a", "_to":"v/b",
                    "confidence":0.1, "payload":"x".repeat(4096)
                }),
            )
            .unwrap();
    }
    backend.adjacency_index("e").unwrap();
    let mut filtered = opts(Direction::Outbound, 1);
    filtered.min_confidence = Some(0.5);
    let mut dead_end = opts(Direction::Outbound, 2);
    dead_end.min_depth = 2;
    let reads = || {
        backend
            .require_store()
            .unwrap()
            .row_reads
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    for (i, point) in [PausePoint::Commit, PausePoint::Committed]
        .into_iter()
        .enumerate()
    {
        let (arrived, receive) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        *backend.paged_pause.lock().unwrap() = Some(Pause {
            point,
            arrived,
            resume,
        });
        let writer = backend.clone();
        let handle = std::thread::spawn(move || {
            writer
                .create_document_impl("docs", json!({"_key":format!("other{i}")}))
                .unwrap();
        });
        receive.recv_timeout(Duration::from_secs(10)).unwrap();
        let before = reads();
        for options in [&filtered, &dead_end] {
            assert!(backend.traverse_impl("v/a", options).unwrap().is_empty());
        }
        let loaded = reads() - before;
        release.send(()).unwrap();
        handle.join().unwrap();
        assert_eq!(loaded, 0);
    }
}
