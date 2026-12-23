//! A paged traversal answers from the store as it is published at one moment:
//! the index it follows, its edges and its vertices, whatever is committed or
//! published while it runs.
//!
//! State `n` of the test graph is an edge `k<n>` in each of two collections
//! and `n` in every vertex; one batch leads from one state to the next, so a
//! traversal that shows two numbers has mixed two states.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionType, GraphBackend, Result, TraversalOpts, TraversalPath,
};
use serde_json::{Value, json};

use super::NativeBackend;
use super::paged_tests::{Database, Pause, PausePoint};
use super::paged_traversal_move_tests::{block, traverse_around};

/// No document cache, and one that holds the whole graph.
const CACHES: [usize; 2] = [0, 1 << 20];
const LISTS: [&[&str]; 3] = [&["one"], &["one", "two"], &["two", "one"]];

fn opts(list: &[&str]) -> TraversalOpts {
    let edges: Vec<Value> = list
        .iter()
        .map(|name| json!({"collection": name}))
        .collect();
    serde_json::from_value(json!({"min_depth": 1, "max_depth": 1, "edges": edges})).unwrap()
}

fn vertex(key: &str, n: usize) -> Value {
    json!({"_key": key, "n": n, "embedding": [n as f64, 1.0]})
}

fn edge(to: &str, n: usize) -> Value {
    json!({"_key": format!("k{n}"), "_from": "v/a", "_to": to})
}

/// The graph in state 0.
fn graph(db: &Database, cache: usize) -> Arc<NativeBackend> {
    let backend = Arc::new(db.open_with_cache(cache));
    for name in ["one", "two"] {
        block(backend.ensure_collection(name, CollectionType::Edge)).unwrap();
    }
    block(backend.ensure_collection("v", CollectionType::Document)).unwrap();
    let insert = |collection: &str, doc| BatchOp::Insert {
        collection: collection.into(),
        doc,
    };
    let mut ops: Vec<_> = ["a", "b", "c"]
        .map(|key| insert("v", vertex(key, 0)))
        .into();
    ops.extend([insert("one", edge("v/b", 0)), insert("two", edge("v/c", 0))]);
    block(backend.execute_batch(ops)).unwrap();
    backend
}

/// The batch that leads to state `n` from the one before it.
fn step(backend: &NativeBackend, n: usize) {
    let mut ops: Vec<_> = ["a", "b", "c"]
        .map(|key| BatchOp::Replace {
            collection: "v".into(),
            key: key.into(),
            doc: vertex(key, n),
        })
        .into();
    for (collection, to) in [("one", "v/b"), ("two", "v/c")] {
        ops.push(BatchOp::Delete {
            collection: collection.into(),
            key: format!("k{}", n - 1),
        });
        ops.push(BatchOp::Insert {
            collection: collection.into(),
            doc: edge(to, n),
        });
    }
    block(backend.execute_batch(ops)).unwrap();
}

fn traverse(backend: &NativeBackend, list: &[&str]) -> Result<Vec<TraversalPath>> {
    backend.traverse_impl("v/a", &opts(list))
}

/// The one state `paths` show: a path for each listed collection, and the
/// same number in every document.
fn state(paths: &[TraversalPath], list: &[&str]) -> usize {
    let mut numbers: Vec<usize> = Vec::new();
    for path in paths {
        for vertex in &path.vertices {
            assert!(vertex.get("embedding").is_none(), "{vertex}");
            let n = vertex["n"].as_u64();
            numbers.push(n.unwrap_or_else(|| panic!("no vertex: {vertex}")) as usize);
        }
        let key = path.edges[0]["_key"].as_str().unwrap();
        numbers.push(key[1..].parse().unwrap());
    }
    assert_eq!(numbers.len(), 3 * list.len(), "{list:?}: {paths:?}");
    numbers.dedup();
    assert_eq!(numbers.len(), 1, "{list:?} mixes states: {paths:?}");
    numbers[0]
}

fn state_of(backend: &NativeBackend, list: &[&str]) -> usize {
    state(&traverse(backend, list).unwrap(), list)
}

/// Pauses the next operation that reaches `point`.
struct Held {
    arrived: mpsc::Receiver<()>,
    resume: mpsc::Sender<()>,
}

fn hold(backend: &NativeBackend, point: PausePoint) -> Held {
    let (arrive, arrived) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    *backend.paged_pause.lock().unwrap() = Some(Pause {
        point,
        arrived: arrive,
        resume: resumed,
    });
    Held { arrived, resume }
}

impl Held {
    fn wait(&self) {
        self.arrived.recv_timeout(Duration::from_secs(10)).unwrap();
    }

    fn release(self) {
        self.resume.send(()).unwrap();
    }
}

fn in_thread<T: Send + 'static>(
    backend: &Arc<NativeBackend>,
    work: impl FnOnce(&NativeBackend) -> T + Send + 'static,
) -> JoinHandle<T> {
    let backend = backend.clone();
    std::thread::spawn(move || work(&backend))
}

#[test]
fn batches_that_land_in_a_walk_are_not_seen_by_it() {
    for cache in CACHES {
        for warm in [false, true] {
            for list in LISTS {
                for batches in 1..=2 {
                    let db = Database::new();
                    let backend = graph(&db, cache);
                    if warm {
                        assert_eq!(state_of(&backend, list), 0);
                    }
                    let during = traverse_around(&backend, "v/a", opts(list), |backend| {
                        (1..=batches).for_each(|n| step(backend, n));
                    });
                    let label = format!("cache {cache}, warm {warm}, {batches} batches");
                    assert_eq!(state(&during, list), 0, "{label}");
                    // The rows it read are not taken for the newer ones.
                    assert_eq!(state_of(&backend, list), batches, "{label}");
                    let b = backend.get_document_impl("v", "b").unwrap().unwrap();
                    assert_eq!(b["n"], batches, "{label}");
                }
            }
        }
    }
}

/// Between a commit and its publication the store is newer than what is
/// published: the traversal shows what is published.
#[test]
fn a_walk_that_starts_while_a_batch_commits_sees_one_state() {
    for cache in CACHES {
        for point in [PausePoint::Commit, PausePoint::Committed] {
            for list in LISTS {
                let db = Database::new();
                let backend = graph(&db, cache);
                assert_eq!(state_of(&backend, list), 0);
                let commit = hold(&backend, point);
                let writer = in_thread(&backend, |backend| step(backend, 1));
                commit.wait();
                assert_eq!(state_of(&backend, list), 0, "cache {cache}, {point:?}");
                // One more starts now and is still on its way when this batch
                // is published and another one follows it.
                let edges = hold(&backend, PausePoint::TraversalEdges);
                let walk = in_thread(&backend, |backend| traverse(backend, list).unwrap());
                edges.wait();
                commit.release();
                writer.join().unwrap();
                step(&backend, 2);
                edges.release();
                let during = walk.join().unwrap();
                assert_eq!(state(&during, list), 0, "cache {cache}, {point:?}");
                assert_eq!(state_of(&backend, list), 2, "cache {cache}, {point:?}");
            }
        }
    }
}

/// A read by key at that moment shows what is published, and what it caches
/// does not reach a walk that started earlier.
#[test]
fn a_read_while_a_batch_commits_leaves_no_newer_row_for_a_walk() {
    for list in LISTS {
        let db = Database::new();
        let backend = graph(&db, 1 << 20);
        for key in ["a", "b", "c"] {
            backend.cache_remove("v", key);
        }
        let edges = hold(&backend, PausePoint::TraversalEdges);
        let walk = in_thread(&backend, |backend| traverse(backend, list).unwrap());
        edges.wait();
        let commit = hold(&backend, PausePoint::Committed);
        let writer = in_thread(&backend, |backend| step(backend, 1));
        commit.wait();
        let read = ["a", "b", "c"].map(|key| {
            let found = backend.get_document_impl("v", key).unwrap().unwrap();
            found["n"].as_u64().unwrap()
        });
        // The edge the batch deletes is there and the one it inserts is not.
        let edge = |key| backend.get_document_impl("one", key).unwrap();
        let moved = [edge("k0"), edge("k1")].map(|edge| edge.is_some());
        edges.release();
        let during = walk.join().unwrap();
        commit.release();
        writer.join().unwrap();
        assert_eq!(state(&during, list), 0);
        assert_eq!((read, moved), ([0, 0, 0], [true, false]));
        assert_eq!(state_of(&backend, list), 1);
    }
}

#[test]
fn a_batch_that_overtakes_a_build_is_not_seen_either() {
    for list in LISTS {
        for overtaken in 0..list.len() {
            let db = Database::new();
            let backend = graph(&db, 1 << 20);
            let mut build = hold(&backend, PausePoint::AdjacencyBuild);
            let walk = in_thread(&backend, |backend| traverse(backend, list).unwrap());
            for _ in 0..overtaken {
                build.wait();
                let next = hold(&backend, PausePoint::AdjacencyBuild);
                build.release();
                build = next;
            }
            build.wait();
            step(&backend, 1);
            build.release();
            assert_eq!(state(&walk.join().unwrap(), list), 0, "{overtaken}");
            assert_eq!(state_of(&backend, list), 1, "{overtaken}");
        }
    }
}

#[test]
fn a_traversal_leaves_its_rows_in_the_cache_for_the_next() {
    let db = Database::new();
    drop(graph(&db, 0));
    // Reopened, so that no write has filled the cache.
    let backend = db.open_with_cache(1 << 20);
    let store = backend.require_store().unwrap();
    let reads = || store.row_reads.load(Ordering::SeqCst);
    let list = &["one", "two"];
    let before = reads();
    assert_eq!(state_of(&backend, list), 0);
    assert_eq!(reads() - before, 5);
    assert_eq!(state_of(&backend, list), 0);
    assert_eq!(reads() - before, 5);
}

#[test]
fn readers_that_wait_for_a_build_share_it() {
    for list in LISTS {
        let db = Database::new();
        let backend = graph(&db, 1 << 20);
        let build = hold(&backend, PausePoint::AdjacencyBuild);
        let first = in_thread(&backend, |backend| state_of(backend, list));
        build.wait();
        let others: Vec<_> = (0..4)
            .map(|i| in_thread(&backend, move |backend| state_of(backend, LISTS[i % 3])))
            .collect();
        std::thread::sleep(Duration::from_millis(100));
        build.release();
        assert_eq!(first.join().unwrap(), 0);
        for other in others {
            assert_eq!(other.join().unwrap(), 0);
        }
        // Each collection is built once: all five read the same revision.
        assert_eq!(backend.adjacency_builds.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn a_reader_that_waited_for_a_build_reads_what_is_published_at_its_turn() {
    for list in LISTS {
        let db = Database::new();
        let backend = graph(&db, 1 << 20);
        let build = hold(&backend, PausePoint::AdjacencyBuild);
        let first = in_thread(&backend, |backend| state_of(backend, list));
        build.wait();
        let waiting = in_thread(&backend, |backend| state_of(backend, list));
        std::thread::sleep(Duration::from_millis(100));
        step(&backend, 1);
        build.release();
        assert_eq!(first.join().unwrap(), 0);
        assert_eq!(waiting.join().unwrap(), 1);
        // The newer indexes are the ones that stay.
        assert_eq!(state_of(&backend, list), 1);
        let builds = backend.adjacency_builds.load(Ordering::SeqCst);
        assert_eq!(builds, 2 * list.len() as u64);
    }
}

fn drop_collection(backend: &NativeBackend, name: &str) {
    block(backend.drop_collection(name)).unwrap();
}

fn assert_gone(found: Result<Vec<TraversalPath>>) {
    let gone = matches!(&found, Err(CogniGraphError::CollectionNotFound(name)) if name == "one");
    assert!(gone, "{found:?}");
}

#[test]
fn a_collection_dropped_in_a_walk_is_still_there_for_it() {
    let list = &["one", "two"];
    for cache in CACHES {
        for dropped in ["one", "v"] {
            let db = Database::new();
            let backend = graph(&db, cache);
            let during = traverse_around(&backend, "v/a", opts(list), |backend| {
                drop_collection(backend, dropped);
            });
            assert_eq!(state(&during, list), 0, "cache {cache}, {dropped}");
            if dropped == "one" {
                assert_gone(traverse(&backend, list));
            } else {
                let after = traverse(&backend, list).unwrap();
                assert_eq!(*after[0].vertices[1], json!({"_id": "v/b"}));
            }
        }
    }
}

#[test]
fn a_collection_is_there_until_its_drop_is_published() {
    for cache in CACHES {
        for point in [PausePoint::Commit, PausePoint::Committed] {
            let db = Database::new();
            let backend = graph(&db, cache);
            let commit = hold(&backend, point);
            let writer = in_thread(&backend, |backend| drop_collection(backend, "one"));
            commit.wait();
            let during = traverse(&backend, &["one"]).unwrap();
            commit.release();
            writer.join().unwrap();
            assert_eq!(state(&during, &["one"]), 0, "cache {cache}, {point:?}");
            assert_gone(traverse(&backend, &["one"]));
        }
    }
}

/// An index finished after its collection was dropped is not kept.
#[test]
fn a_build_overtaken_by_a_drop_leaves_no_index() {
    let db = Database::new();
    let backend = graph(&db, 1 << 20);
    let build = hold(&backend, PausePoint::AdjacencyBuild);
    let walk = in_thread(&backend, |backend| traverse(backend, &["one"]).unwrap());
    build.wait();
    drop_collection(&backend, "one");
    build.release();
    assert_eq!(state(&walk.join().unwrap(), &["one"]), 0);
    assert_eq!(backend.derivatives_in_memory("one"), 0);
}

/// Unpaced writes and reads: every answer is one state, none is older than
/// the answer before it, and a writer sees its own write.
#[test]
fn no_traversal_mixes_states_under_constant_writes() {
    for cache in CACHES {
        let db = Database::new();
        let backend = graph(&db, cache);
        let writing = Arc::new(AtomicBool::new(true));
        let readers: Vec<_> = (0..4)
            .map(|i| {
                let writing = writing.clone();
                in_thread(&backend, move |backend| {
                    let (mut last, mut answers) = (0, 0);
                    while writing.load(Ordering::SeqCst) {
                        let seen = state_of(backend, LISTS[i % 3]);
                        assert!(seen >= last, "{seen} after {last}");
                        last = seen;
                        answers += 1;
                    }
                    answers
                })
            })
            .collect();
        for n in 1..=150 {
            step(&backend, n);
            assert_eq!(state_of(&backend, &["one", "two"]), n);
        }
        writing.store(false, Ordering::SeqCst);
        for reader in readers {
            assert!(reader.join().unwrap() > 0);
        }
    }
}
