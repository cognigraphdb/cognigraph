//! A read that finds its rows through an index shows them as they were
//! published at one moment, in every storage mode.
//!
//! In state `n` of the test data one document, one edge and one vector have
//! the key `k<n>`, and two documents have `n` and `100 - n`. One batch leads
//! from one state to the next, so a read that misses a row, finds two or gets
//! another sum has mixed two states.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionType, Direction, FieldPredicate, GraphBackend, IndexDef,
    PredicateOp, SortOrder, VectorSearchOpts,
};
use serde_json::{Value, json};

use super::super::paged_tests::{Database, PausePoint};
use super::super::paged_traversal_move_tests::block;
use super::super::paged_traversal_snapshot_tests::{hold, in_thread};
use super::super::{NativeBackend, StorageMode, VectorMode};

const PAGED: &[&str] = &["paged", "uncached"];
const STORED: &[&str] = &["embedded", "sidecar", "paged", "uncached"];
const ALL: &[&str] = &["memory", "embedded", "sidecar", "paged", "uncached"];

/// A store of each mode, paged with a cache for all rows and with none.
fn modes(db: &Database, modes: &[&'static str]) -> Vec<(&'static str, Arc<NativeBackend>)> {
    let open = |mode, vectors, storage, cache| {
        let path = db.path().join(format!("{mode}.redb"));
        Arc::new(NativeBackend::open_with_modes(path, vectors, storage, cache).unwrap())
    };
    use StorageMode::{Paged, Resident};
    use VectorMode::{Embedded, Sidecar};
    let stores = modes.iter().map(|&mode| {
        let backend = match mode {
            "memory" => Arc::new(NativeBackend::new()),
            "embedded" => open(mode, Embedded, Resident, 0),
            "sidecar" => open(mode, Sidecar, Resident, 0),
            "paged" => open(mode, Sidecar, Paged, 1 << 20),
            _ => open(mode, Sidecar, Paged, 0),
        };
        seed(&backend);
        (mode, backend)
    });
    stores.collect()
}

fn insert(collection: &str, doc: Value) -> BatchOp {
    BatchOp::Insert {
        collection: collection.into(),
        doc,
    }
}

fn moving(n: usize) -> [BatchOp; 3] {
    let key = format!("k{n}");
    [
        insert(
            "e",
            json!({"_key": key, "_from": "d/a", "_to": "d/b", "tag": "moving"}),
        ),
        insert(
            "d",
            json!({"_key": key, "email": "one@x", "tag": "moving", "part": 1,
                "embedding": [1.0, 0.0]}),
        ),
        // A vector of another length than most.
        insert(
            "d",
            json!({"_key": format!("l{n}"), "email": "long@x", "embedding": [1.0, 0.0, 0.0]}),
        ),
    ]
}

fn seed(backend: &NativeBackend) {
    block(backend.ensure_collection("d", CollectionType::Document)).unwrap();
    block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
    let index = |fields: &[&str], unique: bool| -> IndexDef {
        let def = json!({"index_type": "persistent", "fields": fields, "unique": unique});
        serde_json::from_value(def).unwrap()
    };
    block(backend.ensure_index("d", &index(&["email"], true))).unwrap();
    block(backend.ensure_index("d", &index(&["tag"], false))).unwrap();
    block(backend.ensure_index("d", &index(&["kind", "part"], false))).unwrap();
    let mut ops: Vec<_> = moving(0).into();
    for (key, n) in [("x", 0), ("y", 100)] {
        ops.push(insert(
            "d",
            json!({"_key": key, "n": n, "kind": "sum", "part": 1, "email": key}),
        ));
    }
    // Rows no read is about, so that a list is worth a lookup.
    for i in 0..60 {
        let key = format!("far{i}");
        let far = json!({"_key": key, "tag": "far", "email": key, "embedding": [0.0, 1.0]});
        ops.push(insert("d", far));
        let edge = json!({"_key": key, "_from": "d/f", "_to": "d/g"});
        ops.push(insert("e", edge));
    }
    block(backend.execute_batch(ops)).unwrap();
}

/// The batch that leads to state `n` from the one before it.
fn step(backend: &NativeBackend, n: usize) {
    let mut ops: Vec<_> = [("d", "k"), ("e", "k"), ("d", "l")]
        .map(|(collection, letter)| BatchOp::Delete {
            collection: collection.into(),
            key: format!("{letter}{}", n - 1),
        })
        .into();
    ops.extend(moving(n));
    for (key, n) in [("x", n % 100), ("y", 100 - n % 100)] {
        ops.push(BatchOp::Update {
            collection: "d".into(),
            key: key.into(),
            merge: json!({"n": n}),
        });
    }
    block(backend.execute_batch(ops)).unwrap();
}

fn is(field: &str, value: Value) -> FieldPredicate {
    let op = if value.is_array() {
        PredicateOp::In
    } else {
        PredicateOp::Eq
    };
    FieldPredicate {
        path: vec![field.into()],
        op,
        value,
    }
}

fn list(backend: &NativeBackend, collection: &str, filter: &[FieldPredicate]) -> Vec<Value> {
    let by = block(backend.filter_index(collection, filter)).unwrap();
    assert!(by.is_some(), "no index answers {filter:?}");
    backend
        .list_documents_filtered_impl(collection, filter, None, None, None)
        .unwrap()
}

/// A filter for an index of two fields.
fn both(part: u64) -> Vec<FieldPredicate> {
    vec![is("kind", json!("sum")), is("part", json!(part))]
}

/// The state that the one moving row shows.
fn moved(rows: &[Value]) -> usize {
    assert_eq!(rows.len(), 1, "{rows:?}");
    rows[0]["_key"].as_str().unwrap()[1..].parse().unwrap()
}

/// The state that the two rows of the sum show, below 100.
fn summed(rows: &[Value]) -> usize {
    let numbers: Vec<u64> = rows.iter().map(|row| row["n"].as_u64().unwrap()).collect();
    assert_eq!(numbers.len(), 2, "{rows:?}");
    assert_eq!(numbers[0] + numbers[1], 100, "{rows:?}");
    numbers[0] as usize
}

/// A range from `first` on.
fn from(field: &str, first: &str) -> FieldPredicate {
    FieldPredicate {
        op: PredicateOp::Ge,
        ..is(field, json!(first))
    }
}

/// The last document by its `tag`, read in that order.
fn last(backend: &NativeBackend, filter: &[FieldPredicate]) -> Vec<Value> {
    let sort = SortOrder {
        paths: vec![vec!["tag".into()]],
        descending: true,
    };
    let found = backend.list_documents_sorted_impl("d", filter, &sort, None, 1);
    found.unwrap().expect("no index has the order").documents
}

fn searched(backend: &NativeBackend, query: &[f64], filter: Vec<FieldPredicate>) -> usize {
    let opts = VectorSearchOpts {
        limit: 1,
        threshold: Some(0.9),
        filter,
        model_name: None,
    };
    let hits = backend.vector_search_impl("d", query, &opts).unwrap();
    moved(&hits.into_iter().map(|hit| hit.document).collect::<Vec<_>>())
}

type Read = (&'static str, fn(&NativeBackend) -> usize);

/// Every read through an index, and the state it shows.
const READS: &[Read] = &[
    ("get_edges out", |b| {
        moved(&b.get_edges_impl("e", "d/a", Direction::Outbound).unwrap())
    }),
    ("get_edges in", |b| {
        moved(&b.get_edges_impl("e", "d/b", Direction::Inbound).unwrap())
    }),
    ("a page of edges", |b| {
        let page = b
            .get_edges_page_impl("e", "d/a", Direction::Any, None, 5)
            .unwrap();
        moved(&page.edges)
    }),
    ("_from ==", |b| {
        moved(&list(b, "e", &[is("_from", json!("d/a"))]))
    }),
    ("_to IN", |b| {
        moved(&list(b, "e", &[is("_to", json!(["d/b", "d/none"]))]))
    }),
    ("_key IN", |b| {
        summed(&list(b, "d", &[is("_key", json!(["x", "y"]))]))
    }),
    ("unique ==", |b| {
        moved(&list(b, "d", &[is("email", json!("one@x"))]))
    }),
    ("unique IN", |b| {
        moved(&list(b, "d", &[is("email", json!(["one@x", "two@x"]))]))
    }),
    ("index ==", |b| {
        moved(&list(b, "d", &[is("tag", json!("moving"))]))
    }),
    ("index IN", |b| {
        moved(&list(b, "d", &[is("tag", json!(["moving", "none"]))]))
    }),
    ("index of two fields", |b| summed(&list(b, "d", &both(1)))),
    ("a range", |b| {
        moved(&list(b, "d", &[from("tag", "moving")]))
    }),
    ("a range of _key", |b| {
        summed(&list(b, "d", &[from("_key", "x")]))
    }),
    ("the first of a sort", |b| moved(&last(b, &[]))),
    ("the first of a sort, with a filter", |b| {
        moved(&last(b, &[is("part", json!(1))]))
    }),
    ("vector search", |b| searched(b, &[1.0, 0.0], Vec::new())),
    ("vector search, another length", |b| {
        searched(b, &[1.0, 0.0, 0.0], Vec::new())
    }),
    ("vector search, filter with an index", |b| {
        searched(b, &[1.0, 0.0], vec![is("tag", json!("moving"))])
    }),
    ("vector search, filter without one", |b| {
        searched(b, &[1.0, 0.0], vec![is("part", json!(1))])
    }),
];

/// Batches land once the index has named the rows and before they are read.
/// A resident read holds writers up instead, and shows the same.
#[test]
fn a_batch_between_the_lookup_and_the_rows_is_not_seen() {
    // The writer goes on from state `n` while `read` has its rows to read.
    let check = |mode, backend: &Arc<NativeBackend>, what, read: fn(&NativeBackend) -> usize, n| {
        let lookup = hold(backend, PausePoint::IndexedRows);
        let reader = in_thread(backend, read);
        lookup.wait();
        let (done, written) = mpsc::channel();
        let writer = in_thread(backend, move |backend| {
            step(backend, n + 1);
            step(backend, n + 2);
            done.send(()).unwrap();
        });
        // Resident reads keep the lock: give the writer a moment only.
        let paged = PAGED.contains(&mode);
        let time = Duration::from_millis(if paged { 5_000 } else { 20 });
        let overtaken = written.recv_timeout(time).is_ok();
        assert!(overtaken || !paged, "{mode}, {what}: the writer waited");
        lookup.release();
        let during = reader.join().unwrap();
        writer.join().unwrap();
        assert_eq!(during, n, "{mode}, {what}");
        assert_eq!(read(backend), n + 2, "{mode}, {what}");
    };
    let db = Database::new();
    for (mode, backend) in modes(&db, ALL) {
        for (at, (what, read)) in READS.iter().enumerate() {
            assert_eq!(read(&backend), 2 * at, "{mode}, {what}");
            check(mode, &backend, what, *read, 2 * at);
        }
    }
    // And when the read is the first of all.
    for (what, read) in READS {
        let db = Database::new();
        for (mode, backend) in modes(&db, &["sidecar", "uncached"]) {
            check(mode, &backend, what, *read, 0);
        }
    }
}

/// Between a commit and its publication the store is newer than what is
/// published: every read shows what is published, a scan too.
#[test]
fn a_read_while_a_batch_commits_shows_what_is_published() {
    const SCANS: &[Read] = &[
        ("scan", |b| {
            let rows = b.list_documents_impl("e", Some(1), Some(60)).unwrap();
            moved(&rows)
        }),
        ("scan of fields", |b| {
            let fields = ["_key".to_string()];
            let rows = b
                .list_documents_projected_impl("e", &fields, Some(1), Some(60))
                .unwrap();
            moved(&rows)
        }),
        ("scan after a key", |b| {
            let fields = ["_key".to_string()];
            let after = Some("far99");
            moved(
                &b.list_documents_after_key_impl("e", after, &fields, 5)
                    .unwrap(),
            )
        }),
        ("filtered scan", |b| {
            let filter = [is("kind", json!("sum"))];
            let rows = b
                .list_documents_filtered_impl("d", &filter, None, None, None)
                .unwrap();
            summed(&rows)
        }),
        ("text search", |b| {
            let fields = ["tag".to_string()];
            let found = b.text_search_impl("d", "moving", &fields, 5).unwrap();
            let hits = found.hits.into_iter().map(|hit| hit.document);
            moved(&hits.collect::<Vec<_>>())
        }),
    ];
    for point in [PausePoint::Commit, PausePoint::Committed] {
        let db = Database::new();
        for (mode, backend) in modes(&db, STORED) {
            // An index gets its entries under the write lock, so the read that
            // needs them first waits for the commit.
            for filter in [vec![is("tag", json!(1))], vec![from("tag", "z")], both(1)] {
                block(backend.filter_index("d", &filter)).unwrap();
            }
            // In the first round nothing else is built either.
            for n in 0..3 {
                let commit = hold(&backend, point);
                let writer = in_thread(&backend, move |backend| step(backend, n + 1));
                commit.wait();
                let reads = READS.iter().chain(SCANS);
                let during: Vec<_> = reads.map(|(what, read)| (what, read(&backend))).collect();
                // One build for what is published, whatever the store has.
                assert_eq!(backend.text_index_build_count(), n as u64 + 1, "{mode}");
                commit.release();
                writer.join().unwrap();
                for (what, seen) in during {
                    assert_eq!(seen, n, "{mode}, {what}, {point:?}");
                }
                for (what, read) in READS.iter().chain(SCANS) {
                    assert_eq!(read(&backend), n + 1, "{mode}, {what}, {point:?}");
                }
            }
        }
    }
}

#[test]
fn a_collection_that_is_not_there_is_an_error_and_not_empty() {
    type Try = fn(&NativeBackend) -> cognigraph_core::Result<usize>;
    const READS: &[(&str, Try)] = &[
        ("scan", |b| {
            Ok(b.list_documents_impl("no", None, None)?.len())
        }),
        ("scan of fields", |b| {
            Ok(b.list_documents_projected_impl("no", &[], None, None)?
                .len())
        }),
        ("scan after a key", |b| {
            Ok(b.list_documents_after_key_impl("no", None, &[], 5)?.len())
        }),
        ("filtered scan", |b| {
            let filter = [is("kind", json!("sum"))];
            let rows = b.list_documents_filtered_impl("no", &filter, None, None, None);
            Ok(rows?.len())
        }),
        ("filter on _key", |b| {
            let filter = [is("_key", json!("a"))];
            let rows = b.list_documents_filtered_impl("no", &filter, None, None, None);
            Ok(rows?.len())
        }),
        ("get_edges", |b| {
            Ok(b.get_edges_impl("no", "d/a", Direction::Any)?.len())
        }),
        ("text search", |b| {
            let found = b.text_search_impl("no", "word", &["text".to_string()], 5)?;
            Ok(found.hits.len())
        }),
    ];
    let db = Database::new();
    for (mode, backend) in modes(&db, ALL) {
        for (what, read) in READS {
            let missing = read(&backend);
            assert!(
                matches!(missing, Err(CogniGraphError::CollectionNotFound(_))),
                "{mode}, {what}: {missing:?}"
            );
        }
    }
}

/// Unpaced writes and reads: no answer is older than the one before it.
#[test]
fn no_read_mixes_states_under_constant_writes() {
    let db = Database::new();
    for (mode, backend) in modes(&db, ALL) {
        let writing = Arc::new(AtomicBool::new(true));
        let readers: Vec<_> = (0..3)
            .map(|reader| {
                let writing = writing.clone();
                in_thread(&backend, move |backend| {
                    let mut last = 0;
                    let reads = READS.iter().skip(reader).step_by(3).cycle();
                    for (what, read) in reads {
                        if !writing.load(Ordering::SeqCst) {
                            break;
                        }
                        let seen = read(backend);
                        assert!(seen >= last, "{mode}, {what}: {seen} after {last}");
                        last = seen;
                    }
                })
            })
            .collect();
        for n in 1..=60 {
            step(&backend, n);
            for (what, read) in READS {
                assert_eq!(read(&backend), n, "{mode}, {what}");
            }
        }
        writing.store(false, Ordering::SeqCst);
        for reader in readers {
            reader.join().unwrap();
        }
    }
}

/// A collection dropped after the lookup is still there for a paged read.
#[test]
fn a_collection_dropped_in_a_read_is_still_there_for_it() {
    for (what, read) in READS {
        let db = Database::new();
        for (mode, backend) in modes(&db, PAGED) {
            let lookup = hold(&backend, PausePoint::IndexedRows);
            let read = *read;
            let reader = in_thread(&backend, read);
            lookup.wait();
            for name in ["d", "e"] {
                block(backend.drop_collection(name)).unwrap();
            }
            lookup.release();
            assert_eq!(reader.join().unwrap(), 0, "{mode}, {what}");
            let gone = backend.get_edges_impl("e", "d/a", Direction::Any);
            assert!(matches!(gone, Err(CogniGraphError::CollectionNotFound(_))));
        }
    }
}
