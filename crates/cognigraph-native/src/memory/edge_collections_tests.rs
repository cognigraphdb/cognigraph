//! A traversal over several edge collections while one of them is written: it
//! sees a batch that changes two of them whole or not at all, and it reads
//! each edge from the collection that listed it.

use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use cognigraph_core::{BatchOp, CollectionType, Direction, GraphBackend, TraversalOpts};
use serde_json::json;

use super::paged_tests::{Database, Pause, PausePoint};
use super::paged_traversal_move_tests::{block, render, traverse_around, uncached};
use super::{NativeBackend, StorageMode, VectorMode};

fn opts(max_depth: u32) -> TraversalOpts {
    serde_json::from_value(json!({"min_depth": 1, "max_depth": max_depth,
        "edges": [{"collection": "one"}, {"collection": "two"}]}))
    .unwrap()
}

fn edge(backend: &NativeBackend, collection: &str, key: &str, from: &str, to: &str) {
    let edge = json!({"_key": key, "_from": from, "_to": to});
    backend.create_edge_impl(collection, edge).unwrap();
}

fn collections(backend: &NativeBackend) {
    for name in ["one", "two"] {
        block(backend.ensure_collection(name, CollectionType::Edge)).unwrap();
    }
}

/// An edge from `v/a` to `v/<key>` in both collections, in one batch.
fn link_both(backend: &NativeBackend, key: &str) {
    let insert = |collection: &str| BatchOp::Insert {
        collection: collection.into(),
        doc: json!({"_key": format!("{collection}-{key}"), "_from": "v/a",
            "_to": format!("v/{key}")}),
    };
    block(backend.execute_batch(vec![insert("one"), insert("two")])).unwrap();
}

/// Pauses the next adjacency build once it has read its rows.
fn pause(backend: &NativeBackend) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (arrived, receive) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    *backend.paged_pause.lock().unwrap() = Some(Pause {
        point: PausePoint::AdjacencyBuild,
        arrived,
        resume,
    });
    (receive, release)
}

#[test]
fn a_batch_over_two_collections_is_seen_whole_or_not_at_all() {
    for mode in [StorageMode::Resident, StorageMode::Paged] {
        // Two batches overtake one try. With all its tries overtaken, a
        // resident traversal builds under the lock.
        let tries = super::derived::UNLOCKED_BUILD_ATTEMPTS;
        let most = match mode {
            StorageMode::Paged => 2 * (tries - 1),
            _ => 2 * tries + 1,
        };
        for batches in 1..=most {
            let db = Database::new();
            let backend = match mode {
                StorageMode::Paged => db.open(),
                _ => NativeBackend::open_with_modes(
                    db.path().join("data.redb"),
                    VectorMode::Sidecar,
                    mode,
                    0,
                )
                .unwrap(),
            };
            let backend = Arc::new(backend);
            collections(&backend);
            link_both(&backend, "first");
            let (mut arrived, mut release) = pause(&backend);
            let walker = backend.clone();
            let walk = std::thread::spawn(move || walker.traverse_impl("v/a", &opts(1)).unwrap());
            for batch in 0..batches {
                // The first index is built and the second one is not.
                if arrived.recv_timeout(Duration::from_secs(5)).is_err() {
                    break;
                }
                link_both(&backend, &format!("later{batch}"));
                let next = pause(&backend);
                release.send(()).unwrap();
                (arrived, release) = next;
            }
            backend.paged_pause.lock().unwrap().take();
            release.send(()).ok();
            let found = render(&walk.join().unwrap());
            let of = |name: &str| {
                let marks = found.iter().filter(|path| path.contains(name));
                marks
                    .map(|path| path.rsplit('/').next().unwrap().to_string())
                    .collect::<Vec<_>>()
            };
            assert_eq!(of("one-"), of("two-"), "{mode:?}, {batches}: {found:?}");
            assert!(!found.is_empty(), "{mode:?}, {batches}");
        }
    }
}

/// Both collections have an edge `k`; the one of the second moves while the
/// traversal is on its way.
#[test]
fn an_edge_moved_in_a_later_collection_is_read_from_that_collection() {
    let db = Database::new();
    let backend = uncached(&db);
    collections(&backend);
    edge(&backend, "one", "k", "v/a", "v/b");
    edge(&backend, "two", "k", "v/b", "v/c");
    let before = backend.traverse_impl("v/a", &opts(2)).unwrap();
    assert_eq!(render(&before), ["v/a -k- v/b", "v/a -k- v/b -k- v/c"]);
    let during = traverse_around(&backend, "v/a", opts(2), |backend| {
        let moved = json!({"_from": "v/b", "_to": "v/d"});
        block(backend.replace_document("two", "k", moved)).unwrap();
    });
    assert_eq!(render(&during), ["v/a -k- v/b", "v/a -k- v/b -k- v/d"]);
    let during = traverse_around(&backend, "v/a", opts(2), |backend| {
        let moved = json!({"_from": "v/x", "_to": "v/d"});
        block(backend.replace_document("two", "k", moved)).unwrap();
    });
    assert_eq!(render(&during), ["v/a -k- v/b"]);
}

/// The walk that reads each stored edge follows the direction of its collection.
#[test]
fn a_moved_edge_is_followed_in_the_direction_of_its_collection() {
    let db = Database::new();
    let backend = uncached(&db);
    collections(&backend);
    edge(&backend, "one", "k", "v/a", "v/b");
    edge(&backend, "two", "k", "v/c", "v/b");
    let mut opts = opts(2);
    opts.edges[1].direction = Direction::Inbound;
    let before = backend.traverse_impl("v/a", &opts).unwrap();
    assert_eq!(render(&before), ["v/a -k- v/b", "v/a -k- v/b -k- v/c"]);
    let during = traverse_around(&backend, "v/a", opts, |backend| {
        let moved = json!({"_from": "v/d", "_to": "v/b"});
        block(backend.replace_document("two", "k", moved)).unwrap();
    });
    assert_eq!(render(&during), ["v/a -k- v/b", "v/a -k- v/b -k- v/d"]);
}

/// Each index is built once and stays while its own collection is unchanged.
#[test]
fn a_write_rebuilds_the_index_of_its_own_collection_only() {
    let db = Database::new();
    for backend in [Arc::new(NativeBackend::new()), uncached(&db)] {
        collections(&backend);
        edge(&backend, "one", "k", "v/a", "v/b");
        edge(&backend, "two", "k", "v/b", "v/c");
        let builds = || backend.adjacency_builds.load(Ordering::SeqCst);
        assert_eq!(backend.traverse_impl("v/a", &opts(2)).unwrap().len(), 2);
        assert_eq!(builds(), 2);
        edge(&backend, "two", "l", "v/a", "v/e");
        assert_eq!(backend.traverse_impl("v/a", &opts(2)).unwrap().len(), 3);
        assert_eq!(builds(), 3);
        backend.traverse_impl("v/a", &opts(2)).unwrap();
        assert_eq!(builds(), 3);
    }
}

/// Writes that overtake every index cost a paged traversal a few builds. With
/// one collection there is nothing to agree on, and it takes the first index.
#[test]
fn a_paged_traversal_builds_as_often_as_it_has_to() {
    for (list, most) in [(&["one"][..], 1), (&["one", "two"], 6)] {
        let db = Database::new();
        let backend = uncached(&db);
        collections(&backend);
        link_both(&backend, "first");
        let mut opts = opts(1);
        opts.edges.truncate(list.len());
        let (mut arrived, mut release) = pause(&backend);
        let walker = backend.clone();
        let walk = std::thread::spawn(move || walker.traverse_impl("v/a", &opts).unwrap());
        let mut overtaken = 0;
        while arrived.recv_timeout(Duration::from_secs(2)).is_ok() {
            link_both(&backend, &format!("later{overtaken}"));
            overtaken += 1;
            let next = pause(&backend);
            release.send(()).unwrap();
            (arrived, release) = next;
        }
        backend.paged_pause.lock().unwrap().take();
        assert!(!walk.join().unwrap().is_empty());
        assert_eq!(overtaken, most, "{list:?}");
    }
}
