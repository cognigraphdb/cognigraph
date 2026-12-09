//! Durable commits run outside the state lock: readers proceed while a write
//! syncs, writers stay serialized, and memory changes only after a commit
//! succeeded, together with the stamps and revisions readers check.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use cognigraph_core::{CogniGraphError, CollectionType, GraphBackend, VectorSearchOpts};
use serde_json::{Value, json};
use uuid::Uuid;

use super::paged_tests::{Pause, PausePoint};
use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-commit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn resident(&self) -> NativeBackend {
        NativeBackend::open(self.0.join("resident.redb")).unwrap()
    }
    fn sidecar(&self) -> NativeBackend {
        NativeBackend::open_with_mode(self.0.join("sidecar.redb"), VectorMode::Sidecar).unwrap()
    }
    fn paged(&self) -> NativeBackend {
        NativeBackend::open_with_modes(
            self.0.join("paged.redb"),
            VectorMode::Sidecar,
            StorageMode::Paged,
            1 << 20,
        )
        .unwrap()
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

/// Arm a pause at `point`; returns (arrived, resume).
fn arm(backend: &NativeBackend, point: PausePoint) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (arrived_tx, arrived) = mpsc::channel();
    let (resume, resume_rx) = mpsc::channel();
    *backend.paged_pause.lock().unwrap() = Some(Pause {
        point,
        arrived: arrived_tx,
        resume: resume_rx,
    });
    (arrived, resume)
}

/// Run `work` on another thread; its result, or None if it did not finish
/// within `wait`.
fn within<T: Send + 'static>(
    wait: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> (Option<T>, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    (rx.recv_timeout(wait).ok(), handle)
}

/// How long a step that must happen while a writer is paused may take. The
/// writer never resumes on its own, so a step that waits for the commit can
/// only finish after this bound has passed and the check fails; the bound
/// only has to cover a slow machine. A debug build under heavy CPU contention
/// took 3.7 s for a text search that builds its index.
const WHILE_PAUSED: Duration = Duration::from_secs(30);

fn seed(backend: &NativeBackend) {
    block(backend.create_document("r", json!({"_key": "x", "text": "steady reader"}))).unwrap();
    block(backend.create_document("w", json!({"_key": "seed", "text": "first"}))).unwrap();
}

#[test]
fn reads_complete_while_a_commit_is_in_progress() {
    let dir = TempDir::new();
    for (mode, backend) in [("resident", dir.resident()), ("paged", dir.paged())] {
        let backend = Arc::new(backend);
        seed(&backend);
        let (arrived, resume) = arm(&backend, PausePoint::Commit);
        let writer = {
            let backend = backend.clone();
            std::thread::spawn(move || {
                block(backend.create_document("w", json!({"_key": "k", "text": "new"})))
            })
        };
        arrived
            .recv_timeout(WHILE_PAUSED)
            .expect("writer reached the commit");

        let reader = backend.clone();
        let (read, reader_thread) = within(WHILE_PAUSED, move || {
            let other = block(reader.get_document("r", "x")).unwrap();
            let pending = block(reader.get_document("w", "k")).unwrap();
            let listed = block(reader.list_documents("w", None, None)).unwrap().len();
            (other, pending, listed)
        });
        resume.send(()).unwrap();
        writer.join().unwrap().unwrap();
        reader_thread.join().unwrap();

        let (other, pending, listed) =
            read.unwrap_or_else(|| panic!("{mode}: a read waited for the commit"));
        assert_eq!(other.unwrap()["text"], json!("steady reader"), "{mode}");
        assert!(
            pending.is_none(),
            "{mode}: an unpublished write is not visible"
        );
        assert_eq!(listed, 1, "{mode}: listing sees the published state only");
        assert_eq!(
            block(backend.get_document("w", "k")).unwrap().unwrap()["text"],
            json!("new"),
            "{mode}: the write is visible once published"
        );
    }
}

#[test]
fn a_second_writer_on_the_same_key_waits_for_the_first_and_sees_it() {
    let dir = TempDir::new();
    for (mode, backend) in [("resident", dir.resident()), ("paged", dir.paged())] {
        let backend = Arc::new(backend);
        seed(&backend);
        let (arrived, resume) = arm(&backend, PausePoint::Commit);
        let first = {
            let backend = backend.clone();
            std::thread::spawn(move || {
                block(backend.create_document("w", json!({"_key": "k", "by": "first"})))
            })
        };
        arrived.recv_timeout(WHILE_PAUSED).unwrap();
        let second = backend.clone();
        let (early, second_thread) = within(Duration::from_millis(300), move || {
            block(second.create_document("w", json!({"_key": "k", "by": "second"})))
        });
        assert!(
            early.is_none(),
            "{mode}: the second writer must wait for the first"
        );
        resume.send(()).unwrap();
        first.join().unwrap().unwrap();
        second_thread.join().unwrap();
        // The second create ran after the first published: it conflicts.
        let again = block(backend.create_document("w", json!({"_key": "k", "by": "third"})));
        assert!(
            matches!(again, Err(CogniGraphError::DocumentConflict(_))),
            "{mode}"
        );
        assert_eq!(
            block(backend.get_document("w", "k")).unwrap().unwrap()["by"],
            json!("first"),
            "{mode}"
        );
    }
}

#[test]
fn a_failed_commit_leaves_memory_stamps_and_store_untouched() {
    let dir = TempDir::new();
    for (mode, open) in [
        (
            "resident",
            TempDir::resident as fn(&TempDir) -> NativeBackend,
        ),
        ("paged", TempDir::paged),
    ] {
        {
            let backend = open(&dir);
            seed(&backend);
            let stamp = backend.collection_version("w");
            backend.fail_next_commit.store(true, Ordering::SeqCst);
            let failed = block(backend.create_document("w", json!({"_key": "lost", "text": "x"})));
            assert!(failed.is_err(), "{mode}");
            assert!(
                block(backend.get_document("w", "lost")).unwrap().is_none(),
                "{mode}"
            );
            assert_eq!(
                backend.collection_version("w"),
                stamp,
                "{mode}: no stamp for a failed write"
            );
            block(backend.create_document("w", json!({"_key": "kept", "text": "y"}))).unwrap();
            assert_ne!(backend.collection_version("w"), stamp, "{mode}");
        }
        let reopened = open(&dir);
        assert!(
            block(reopened.get_document("w", "lost")).unwrap().is_none(),
            "{mode}"
        );
        assert!(
            block(reopened.get_document("w", "kept")).unwrap().is_some(),
            "{mode}"
        );
    }
}

#[test]
fn a_create_in_an_existing_collection_does_not_rewrite_its_catalog_row() {
    let dir = TempDir::new();
    for (mode, backend) in [("resident", dir.resident()), ("paged", dir.paged())] {
        block(backend.create_document("w", json!({"_key": "a"}))).unwrap();
        assert!(
            backend.last_commit_wrote_catalog.load(Ordering::SeqCst),
            "{mode}: first create registers the collection"
        );
        block(backend.create_document("w", json!({"_key": "b"}))).unwrap();
        assert!(
            !backend.last_commit_wrote_catalog.load(Ordering::SeqCst),
            "{mode}: document create"
        );
        block(backend.ensure_collection("e", CollectionType::Edge)).unwrap();
        block(backend.create_edge("e", json!({"_key": "1", "_from": "w/a", "_to": "w/b"})))
            .unwrap();
        assert!(
            !backend.last_commit_wrote_catalog.load(Ordering::SeqCst),
            "{mode}: edge create"
        );
        for (round, note) in [(1, "inserting"), (2, "updating")] {
            block(backend.upsert_edge("e", "w/a", "w/b", "r", json!({"round": round}))).unwrap();
            assert!(
                !backend.last_commit_wrote_catalog.load(Ordering::SeqCst),
                "{mode}: edge upsert {note}"
            );
        }
    }
}

#[test]
fn a_text_index_built_during_a_commit_is_not_kept_after_publication() {
    let dir = TempDir::new();
    let backend = Arc::new(dir.resident());
    seed(&backend);
    let fields = vec!["text".to_string()];
    let (arrived, resume) = arm(&backend, PausePoint::Committed);
    let writer = {
        let backend = backend.clone();
        std::thread::spawn(move || {
            block(backend.create_document("w", json!({"_key": "z", "text": "zebra crossing"})))
        })
    };
    arrived.recv_timeout(WHILE_PAUSED).unwrap();
    let reader = backend.clone();
    let reader_fields = fields.clone();
    let (during, reader_thread) = within(WHILE_PAUSED, move || {
        block(reader.text_search("w", "zebra", &reader_fields, 10))
            .unwrap()
            .len()
    });
    resume.send(()).unwrap();
    writer.join().unwrap().unwrap();
    reader_thread.join().unwrap();
    assert_eq!(during.expect("text search waited for the commit"), 0);
    let after = block(backend.text_search("w", "zebra", &fields, 10)).unwrap();
    assert_eq!(
        after.len(),
        1,
        "the index built from pre-publication data is stale"
    );
}

fn vector(i: usize) -> Value {
    json!(
        (0..4)
            .map(|d| ((i + d) % 5) as f64 + 0.5)
            .collect::<Vec<_>>()
    )
}

#[test]
fn a_vector_search_during_a_commit_does_not_rebuild_the_sidecar() {
    let dir = TempDir::new();
    for (mode, backend) in [("sidecar", dir.sidecar()), ("paged", dir.paged())] {
        let backend = Arc::new(backend);
        for i in 0..8 {
            block(backend.create_document(
                "v",
                json!({"_key": format!("v{i}"), "embedding": vector(i)}),
            ))
            .unwrap();
        }
        let opts: VectorSearchOpts =
            serde_json::from_value(json!({"threshold": null, "limit": 3})).unwrap();
        let query: Vec<f64> = vec![9.0, -9.0, 9.0, -9.0];
        block(backend.vector_search("v", &query, &opts)).unwrap();
        let rebuilds = backend.sidecar_rebuilds.load(Ordering::SeqCst);

        let (arrived, resume) = arm(&backend, PausePoint::Committed);
        let writer = {
            let backend = backend.clone();
            std::thread::spawn(move || {
                block(backend.create_document(
                    "v",
                    json!({"_key": "best", "embedding": [9.0, -9.0, 9.0, -9.0]}),
                ))
            })
        };
        arrived.recv_timeout(WHILE_PAUSED).unwrap();
        let reader = backend.clone();
        let reader_opts = opts.clone();
        let reader_query = query.clone();
        let (during, reader_thread) = within(WHILE_PAUSED, move || {
            block(reader.vector_search("v", &reader_query, &reader_opts))
                .unwrap()
                .len()
        });
        resume.send(()).unwrap();
        writer.join().unwrap().unwrap();
        reader_thread.join().unwrap();
        assert!(
            during.is_some(),
            "{mode}: vector search waited for the commit"
        );
        let after = block(backend.vector_search("v", &query, &opts)).unwrap();
        assert_eq!(after[0].document["_key"], json!("best"), "{mode}");
        assert_eq!(
            backend.sidecar_rebuilds.load(Ordering::SeqCst),
            rebuilds,
            "{mode}: the commit window must not force a sidecar rebuild"
        );
    }
}
