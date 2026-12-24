//! The adjacency index of a collection is built once and then follows the
//! writes to it, in every storage mode.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use cognigraph_core::{
    BatchOp, CollectionType, Direction, FieldPredicate, GraphBackend, PredicateOp, lookup_allowance,
};
use serde_json::{Value, json};

use super::super::adjacency::{AdjacencyIndex, tests::built};
use super::super::paged_tests::{Database, PausePoint};
use super::super::paged_traversal_move_tests::block;
use super::super::paged_traversal_snapshot_tests::{hold, in_thread};
use super::super::{NativeBackend, StorageMode, VectorMode};

fn modes(db: &Database) -> Vec<(&'static str, Arc<NativeBackend>)> {
    let open = |file: &str, vectors, storage| {
        let path = db.path().join(file);
        Arc::new(NativeBackend::open_with_modes(path, vectors, storage, 0).unwrap())
    };
    vec![
        ("memory", Arc::new(NativeBackend::new())),
        (
            "embedded",
            open("e.redb", VectorMode::Embedded, StorageMode::Resident),
        ),
        (
            "sidecar",
            open("s.redb", VectorMode::Sidecar, StorageMode::Resident),
        ),
        (
            "paged",
            open("p.redb", VectorMode::Sidecar, StorageMode::Paged),
        ),
    ]
}

fn edge(key: &str, from: &str, to: &str) -> Value {
    json!({"_key": key, "_from": from, "_to": to})
}

fn insert(doc: Value) -> BatchOp {
    BatchOp::Insert {
        collection: "e".into(),
        doc,
    }
}

fn builds(backend: &NativeBackend) -> u64 {
    backend.adjacency_builds.load(Ordering::SeqCst)
}

/// The index equals one built from the rows as a scan returns them.
fn assert_current(backend: &NativeBackend, label: &str) {
    let rows = backend.list_documents_impl("e", None, None).unwrap();
    let rows: BTreeMap<String, Value> = rows
        .into_iter()
        .map(|row| (row["_key"].as_str().unwrap().to_string(), row))
        .collect();
    let index = backend.adjacency_index("e").unwrap();
    assert_eq!(index.lists(), built(&rows).lists(), "{label}");
}

type Write = (&'static str, fn(&NativeBackend));

/// Every way a row of an edge collection is written.
const WRITES: &[Write] = &[
    ("create", |b| {
        block(b.create_edge("e", edge("m", "v/a", "v/z"))).unwrap();
    }),
    ("upsert, new", |b| {
        block(b.upsert_edge("e", "v/a", "v/u", "r", json!({}))).unwrap();
    }),
    ("upsert, changed", |b| {
        block(b.upsert_edge("e", "v/a", "v/u", "r", json!({"confidence": 0.5}))).unwrap();
    }),
    ("update that moves it", |b| {
        block(b.update_document("e", "m", json!({"_to": "v/a"}))).unwrap();
    }),
    ("replace", |b| {
        block(b.replace_document("e", "m", json!({"_from": "v/b", "_to": "v/c"}))).unwrap();
    }),
    ("batch", |b| {
        block(b.execute_batch(vec![
            BatchOp::Delete {
                collection: "e".into(),
                key: "m".into(),
            },
            insert(edge("m", "v/c", "v/c")),
            insert(edge("a", "v/a", "v/b")),
            BatchOp::Update {
                collection: "e".into(),
                key: "a".into(),
                merge: json!({"confidence": 0.1}),
            },
        ]))
        .unwrap();
    }),
    ("import", |b| {
        let documents = json!({"i1": edge("i1", "v/a", "v/i"), "m": edge("m", "v/i", "v/a")});
        let snapshot = json!({"collections": {"e": {"type": "edge", "documents": documents}}});
        block(b.import_json(&snapshot)).unwrap();
    }),
    ("delete", |b| {
        for key in ["m", "a"] {
            block(b.delete_document("e", key)).unwrap();
        }
    }),
];

#[test]
fn every_kind_of_write_reaches_the_index_without_a_build() {
    let db = Database::new();
    for (mode, backend) in modes(&db) {
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        block(backend.create_edge("e", edge("k", "v/a", "v/b"))).unwrap();
        assert_current(&backend, mode);
        for (what, write) in WRITES {
            write(&backend);
            assert_current(&backend, &format!("{mode}, {what}"));
        }
        // And all of them before one read.
        WRITES.iter().for_each(|(_, write)| write(&backend));
        assert_current(&backend, mode);
        assert_eq!(builds(&backend), 1, "{mode}");
    }
}

#[test]
fn a_failed_write_leaves_the_index_as_it_is() {
    let db = Database::new();
    for (mode, backend) in modes(&db).into_iter().skip(1) {
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        block(backend.create_edge("e", edge("k", "v/a", "v/b"))).unwrap();
        assert_current(&backend, mode);
        backend.fail_next_commit.store(true, Ordering::SeqCst);
        block(backend.create_edge("e", edge("l", "v/a", "v/c"))).unwrap_err();
        assert_current(&backend, mode);
        assert_eq!(builds(&backend), 1, "{mode}");
    }
}

/// So many writes that building is cheaper: they are not kept for a reader.
#[test]
fn an_index_that_many_writes_overtook_is_built_again() {
    let db = Database::new();
    for (mode, backend) in modes(&db) {
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        block(backend.create_edge("e", edge("k", "v/a", "v/b"))).unwrap();
        assert_current(&backend, mode);
        let many = |from: usize| {
            let edges = (from..from + 600).map(|i| insert(edge(&format!("k{i}"), "v/a", "v/b")));
            block(backend.execute_batch(edges.collect())).unwrap();
        };
        many(0);
        assert_current(&backend, mode);
        assert_eq!(builds(&backend), 1, "{mode}: 600 are fewer than a build");
        many(600);
        many(1200);
        assert_eq!(
            backend.derivatives_in_memory("e"),
            0,
            "{mode}: nothing is kept until the next read"
        );
        assert_current(&backend, mode);
        assert_eq!(builds(&backend), 2, "{mode}");
    }
}

#[test]
fn writes_during_a_build_are_in_the_index_it_leaves() {
    let db = Database::new();
    for (mode, backend) in modes(&db) {
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        block(backend.create_edge("e", edge("k", "v/a", "v/b"))).unwrap();
        let build = hold(&backend, PausePoint::AdjacencyBuild);
        let reader = in_thread(&backend, |b| {
            let found = b.get_edges_impl("e", "v/a", Direction::Any).unwrap();
            found.len()
        });
        build.wait();
        block(backend.create_edge("e", edge("l", "v/a", "v/c"))).unwrap();
        block(backend.update_document("e", "k", json!({"_from": "v/d"}))).unwrap();
        build.release();
        assert_eq!(reader.join().unwrap(), 1, "{mode}: only `l` is left");
        assert_current(&backend, mode);
        assert_eq!(builds(&backend), 1, "{mode}");
    }
}

#[test]
fn a_collection_dropped_and_made_again_during_a_build_has_its_own_index() {
    let db = Database::new();
    for (mode, backend) in modes(&db) {
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        block(backend.create_edge("e", edge("old", "v/a", "v/b"))).unwrap();
        let build = hold(&backend, PausePoint::AdjacencyBuild);
        let reader = in_thread(&backend, |b| {
            let found = b.get_edges_impl("e", "v/a", Direction::Any).unwrap();
            found.iter().map(|e| e["_key"].clone()).collect::<Vec<_>>()
        });
        build.wait();
        block(backend.drop_collection("e")).unwrap();
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        block(backend.create_edge("e", edge("new", "v/a", "v/c"))).unwrap();
        build.release();
        assert_eq!(reader.join().unwrap(), ["new"], "{mode}");
        assert_current(&backend, mode);
    }
}

/// A build that fails leaves nothing that later writes would be kept for.
#[test]
fn a_build_that_fails_leaves_no_index() {
    let db = Database::new();
    let (mode, backend) = modes(&db).pop().unwrap();
    block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
    for key in ["k", "l"] {
        block(backend.create_edge("e", edge(key, "v/a", "v/b"))).unwrap();
    }
    let store = backend.require_store().unwrap();
    *store.failing_row.lock().unwrap() = Some(("e".into(), "l".into()));
    backend.adjacency_index("e").err().expect("a failed build");
    assert_eq!(backend.derivatives_in_memory("e"), 0, "{mode}");
    *store.failing_row.lock().unwrap() = None;
    assert_current(&backend, mode);
}

/// Random writes and reads in all modes, with a walk's copy held over some
/// of the writes.
#[test]
fn random_writes_leave_the_index_the_rows_build() {
    let db = Database::new();
    for (mode, backend) in modes(&db) {
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut held = None;
        for round in 0..150 {
            let key = format!("k{}", below(30));
            let (from, to) = (format!("v/{}", below(4)), format!("v/{}", below(9)));
            let exists = backend.contains_document("e", &key).unwrap();
            match (exists, below(3)) {
                (false, _) => {
                    block(backend.create_edge("e", edge(&key, &from, &to))).unwrap();
                }
                (true, 0) => {
                    block(backend.delete_document("e", &key)).unwrap();
                }
                (true, 1) => {
                    let confidence = json!({"confidence": below(5) as f64 / 4.0});
                    block(backend.update_document("e", &key, confidence)).unwrap();
                }
                (true, _) => {
                    block(backend.update_document("e", &key, json!({"_to": to}))).unwrap();
                }
            }
            if below(4) == 0 {
                assert_current(&backend, &format!("{mode}, round {round}"));
                if let Some((index, lists)) = held.take() {
                    let index: Arc<AdjacencyIndex> = index;
                    assert_eq!(index.lists(), lists, "{mode}, round {round}: a held copy");
                }
                let index = backend.adjacency_index("e").unwrap();
                let lists = index.lists();
                held = Some((index, lists));
            }
        }
        assert_eq!(builds(&backend), 1, "{mode}");
    }
}

#[test]
fn a_collection_dropped_and_made_again_has_only_its_new_edges() {
    let db = Database::new();
    for (mode, backend) in modes(&db) {
        for (key, to) in [("k", "v/b"), ("n", "v/c")] {
            block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
            block(backend.create_edge("e", edge(key, "v/a", to))).unwrap();
            assert_current(&backend, mode);
            let edges = backend.get_edges_impl("e", "v/a", Direction::Any).unwrap();
            let keys: Vec<_> = edges.iter().map(|edge| &edge["_key"]).collect();
            assert_eq!(keys, [key], "{mode}");
            block(backend.drop_collection("e")).unwrap();
        }
    }
}

#[test]
fn a_list_too_long_to_look_up_needs_no_index() {
    let list = |field: &str, vertices: usize| FieldPredicate {
        path: vec![field.into()],
        op: PredicateOp::In,
        value: (0..vertices).map(|n| json!(format!("v/{n}"))).collect(),
    };
    let long = lookup_allowance(1) + 1;
    let db = Database::new();
    for (mode, backend) in modes(&db) {
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        block(backend.create_edge("e", edge("k", "v/0", "v/a"))).unwrap();
        let by = |filter: &[FieldPredicate]| {
            let index = block(backend.filter_index("e", filter)).unwrap();
            index.map(|index| index.field)
        };
        assert_eq!(by(&[list("_from", long)]), None, "{mode}");
        assert_eq!(builds(&backend), 0, "{mode}");
        // Of two lists the one that is short enough.
        let both = [list("_from", long), list("_to", long - 1)];
        assert_eq!(by(&both).as_deref(), Some("_to"), "{mode}");
        assert_eq!(builds(&backend), 1, "{mode}");
    }
}
