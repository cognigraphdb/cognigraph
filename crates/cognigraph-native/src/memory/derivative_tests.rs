//! Derived read indexes (quantized vectors, adjacency, text): stamped per
//! collection, built once per stamp however many readers miss together,
//! and built without holding the state lock that writers need.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use cognigraph_core::{CollectionType, GraphBackend, TraversalOpts, VectorSearchOpts};
use serde_json::json;
use uuid::Uuid;

use super::NativeBackend;
use super::paged_tests::{Pause, PausePoint};

const DIM: usize = 8;

pub(super) struct TempDir(pub(super) PathBuf);
impl TempDir {
    pub(super) fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-derivatives-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    pub(super) fn backend(&self, persistent: bool) -> NativeBackend {
        if persistent {
            NativeBackend::open(self.0.join("db.redb")).unwrap()
        } else {
            NativeBackend::new()
        }
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn embedding(i: usize) -> Vec<f64> {
    (0..DIM)
        .map(|d| ((i * 7 + d * 3) % 11) as f64 - 4.5)
        .collect()
}

pub(super) fn write_a(backend: &NativeBackend, key: &str, i: usize) {
    block(backend.create_document(
        "a",
        json!({"_key": key, "text": format!("alpha document {i}"), "embedding": embedding(i)}),
    ))
    .unwrap();
}

fn write_b(backend: &NativeBackend, i: usize) {
    block(backend.create_document("b", json!({"_key": format!("b{i}"), "text": "bravo"}))).unwrap();
}

fn link_a(backend: &NativeBackend, from: &str, to: &str) {
    block(backend.create_edge(
        "a_edges",
        json!({"_from": format!("a/{from}"), "_to": format!("a/{to}")}),
    ))
    .unwrap();
}

/// Collection `a` with `docs` documents (text and embedding), a chain of
/// edges between them in `a_edges`, and an empty unrelated collection `b`.
pub(super) fn seed(backend: &NativeBackend, docs: usize) {
    block(async {
        backend
            .ensure_collection("a", CollectionType::Document)
            .await
            .unwrap();
        backend
            .ensure_collection("a_edges", CollectionType::Edge)
            .await
            .unwrap();
        backend
            .ensure_collection("b", CollectionType::Document)
            .await
            .unwrap();
    });
    for i in 0..docs {
        write_a(backend, &format!("a{i}"), i);
    }
    for i in 1..docs {
        link_a(backend, &format!("a{}", i - 1), &format!("a{i}"));
    }
}

fn vector_a(backend: &NativeBackend) -> Vec<String> {
    let opts: VectorSearchOpts =
        serde_json::from_value(json!({"threshold": null, "limit": 100})).unwrap();
    keys(
        backend
            .vector_search_impl("a", &embedding(3), &opts)
            .unwrap(),
    )
}

pub(super) fn text_a(backend: &NativeBackend) -> Vec<String> {
    keys(
        backend
            .text_search_impl("a", "alpha", &["text".to_string()], 1000)
            .unwrap()
            .hits,
    )
}

fn traverse_a(backend: &NativeBackend) -> usize {
    let opts: TraversalOpts = serde_json::from_value(
        json!({"edges": [{"collection": "a_edges", "direction": "any"}], "max_depth": 1}),
    )
    .unwrap();
    backend.traverse_impl("a/a0", &opts).unwrap().len()
}

fn keys(hits: Vec<cognigraph_core::SearchHit>) -> Vec<String> {
    hits.into_iter()
        .filter_map(|hit| {
            hit.document
                .get("_key")
                .and_then(|k| k.as_str())
                .map(str::to_string)
        })
        .collect()
}

fn search_a(backend: &NativeBackend) {
    vector_a(backend);
    text_a(backend);
    traverse_a(backend);
}

/// [quantized, adjacency, text] builds so far.
fn builds(backend: &NativeBackend) -> [u64; 3] {
    [
        backend.quantized_builds.load(Ordering::Relaxed),
        backend.adjacency_builds.load(Ordering::Relaxed),
        backend.text_index_build_count(),
    ]
}

#[test]
fn writes_to_another_collection_keep_this_collections_indexes() {
    for persistent in [false, true] {
        let dir = TempDir::new();
        let backend = dir.backend(persistent);
        seed(&backend, 20);
        search_a(&backend);
        assert_eq!(builds(&backend), [1, 1, 1], "persistent={persistent}");

        for i in 0..5 {
            write_b(&backend, i);
            search_a(&backend);
        }
        assert_eq!(
            builds(&backend),
            [1, 1, 1],
            "persistent={persistent}: writes to b rebuilt a's indexes"
        );

        // A write to `a` rebuilds a's document indexes, not the edge collection's.
        write_a(&backend, "a-late", 99);
        search_a(&backend);
        assert_eq!(builds(&backend), [2, 1, 2], "persistent={persistent}");
        assert!(vector_a(&backend).contains(&"a-late".to_string()));
        assert!(text_a(&backend).contains(&"a-late".to_string()));

        // An edge write rebuilds nothing, and the traversal sees it.
        let before = traverse_a(&backend);
        link_a(&backend, "a0", "a-late");
        assert_eq!(traverse_a(&backend), before + 1);
        search_a(&backend);
        assert_eq!(builds(&backend), [2, 1, 2], "persistent={persistent}");
    }
}

#[test]
fn a_saved_text_index_stays_current_across_restart_after_writes_to_other_collections() {
    let dir = TempDir::new();
    {
        let backend = dir.backend(true);
        seed(&backend, 10);
        assert_eq!(text_a(&backend).len(), 10);
        write_b(&backend, 1);
        write_b(&backend, 2);
    }
    let reopened = dir.backend(true);
    assert_eq!(text_a(&reopened).len(), 10);
    assert_eq!(
        reopened.text_index_build_count(),
        0,
        "the saved index was rebuilt"
    );

    write_a(&reopened, "a-after", 50);
    drop(reopened);
    let again = dir.backend(true);
    assert_eq!(text_a(&again).len(), 11);
    assert_eq!(
        again.text_index_build_count(),
        1,
        "a write to `a` must invalidate the saved index"
    );
}

/// Pause the first build at `point`, start more readers while it is held,
/// release it, and return how many builds the readers caused together.
fn readers_during_a_paused_build(
    backend: &Arc<NativeBackend>,
    point: PausePoint,
    read: fn(&NativeBackend),
    count: fn(&NativeBackend) -> u64,
) -> u64 {
    let before = count(backend);
    let (arrived_tx, arrived_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    *backend.paged_pause.lock().unwrap() = Some(Pause {
        point,
        arrived: arrived_tx,
        resume: resume_rx,
    });
    let first = {
        let backend = backend.clone();
        std::thread::spawn(move || read(&backend))
    };
    arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let others: Vec<_> = (0..5)
        .map(|_| {
            let backend = backend.clone();
            std::thread::spawn(move || read(&backend))
        })
        .collect();
    std::thread::sleep(Duration::from_millis(150));
    resume_tx.send(()).unwrap();
    first.join().unwrap();
    for other in others {
        other.join().unwrap();
    }
    count(backend) - before
}

#[test]
fn concurrent_first_reads_build_each_index_once() {
    let backend = Arc::new(NativeBackend::new());
    seed(&backend, 200);
    // The adjacency is built by the first read only, the others after a write
    // as well.
    vector_a(&backend);
    text_a(&backend);
    write_a(&backend, "a-new", 300);
    link_a(&backend, "a0", "a-new");

    let quantized = readers_during_a_paused_build(
        &backend,
        PausePoint::QuantizedBuild,
        |b| {
            vector_a(b);
        },
        |b| b.quantized_builds.load(Ordering::Relaxed),
    );
    let adjacency = readers_during_a_paused_build(
        &backend,
        PausePoint::AdjacencyBuild,
        |b| {
            traverse_a(b);
        },
        |b| b.adjacency_builds.load(Ordering::Relaxed),
    );
    let text = readers_during_a_paused_build(
        &backend,
        PausePoint::TextBuild,
        |b| {
            text_a(b);
        },
        NativeBackend::text_index_build_count,
    );
    assert_eq!([quantized, adjacency, text], [1, 1, 1]);
}

#[test]
fn writes_commit_while_an_index_rebuild_is_in_progress() {
    for (point, read) in [
        (
            PausePoint::QuantizedBuild,
            vector_a as fn(&NativeBackend) -> Vec<String>,
        ),
        (
            PausePoint::TextBuild,
            text_a as fn(&NativeBackend) -> Vec<String>,
        ),
    ] {
        let backend = Arc::new(NativeBackend::new());
        seed(&backend, 200);
        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        *backend.paged_pause.lock().unwrap() = Some(Pause {
            point,
            arrived: arrived_tx,
            resume: resume_rx,
        });
        let reader = {
            let backend = backend.clone();
            std::thread::spawn(move || read(&backend))
        };
        arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();

        let (done_tx, done_rx) = mpsc::channel();
        let writer = {
            let backend = backend.clone();
            std::thread::spawn(move || {
                write_b(&backend, 1);
                write_a(&backend, "a-during", 3);
                done_tx.send(()).unwrap();
            })
        };
        let committed = done_rx.recv_timeout(Duration::from_secs(2)).is_ok();
        resume_tx.send(()).unwrap();
        let during = reader.join().unwrap();
        writer.join().unwrap();
        assert!(
            committed,
            "{point:?}: the writes waited for the index build"
        );

        // The search that overlapped the write answers from a consistent
        // index; the next one sees the new document.
        assert!(during.len() >= 100, "{point:?}: {}", during.len());
        assert!(
            read(&backend).contains(&"a-during".to_string()),
            "{point:?}"
        );
    }
}
