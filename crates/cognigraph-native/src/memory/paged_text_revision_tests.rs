//! Paged text search and the revision its index is stamped with: a search
//! that read the collection's revision before a write uses the index a later
//! search built, and a build is stamped with the revision of the data it
//! read.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde_json::json;

use super::NativeBackend;
use super::paged_tests::{Database, Pause, PausePoint};

fn keys(backend: &NativeBackend, query: &str) -> Vec<String> {
    let mut keys: Vec<String> = backend
        .text_search_impl("docs", query, &["text".to_string()], 10)
        .unwrap()
        .hits
        .into_iter()
        .map(|hit| hit.document["_key"].as_str().unwrap().to_string())
        .collect();
    keys.sort();
    keys
}

fn write(backend: &NativeBackend, key: &str, text: &str) {
    backend
        .create_document_impl("docs", json!({"_key": key, "text": text}))
        .unwrap();
}

/// Starts a search for "alpha" on another thread and returns once it has
/// reached `point`; the returned sender releases it.
fn paused_search(
    backend: &Arc<NativeBackend>,
    point: PausePoint,
) -> (mpsc::Sender<()>, std::thread::JoinHandle<Vec<String>>) {
    let (arrived_tx, arrived_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    *backend.paged_pause.lock().unwrap() = Some(Pause {
        point,
        arrived: arrived_tx,
        resume: resume_rx,
    });
    let searcher = backend.clone();
    let search = std::thread::spawn(move || keys(&searcher, "alpha"));
    arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    (resume_tx, search)
}

/// A fresh backend on the same store opens the saved index instead of
/// building one only if the saved index is stamped with the current revision.
fn reopened_builds(db: &Database, backend: Arc<NativeBackend>) -> u64 {
    drop(Arc::into_inner(backend).expect("no other handle to the backend"));
    let reopened = db.open();
    assert_eq!(keys(&reopened, "alpha"), ["a", "b"]);
    reopened.text_index_build_count()
}

#[test]
fn a_search_that_read_an_older_revision_uses_the_index_built_after_the_write() {
    let db = Database::new();
    let backend = Arc::new(db.open());
    write(&backend, "a", "alpha");
    let (resume, first) = paused_search(&backend, PausePoint::TextRevision);

    write(&backend, "b", "alpha beta");
    assert_eq!(keys(&backend, "alpha"), ["a", "b"]);
    assert_eq!(backend.text_index_build_count(), 1);

    resume.send(()).unwrap();
    assert_eq!(first.join().unwrap(), ["a", "b"]);
    assert_eq!(
        backend.text_index_build_count(),
        1,
        "the paused search rebuilt the index for the revision it read on entry"
    );
    assert_eq!(keys(&backend, "alpha"), ["a", "b"]);
    assert_eq!(backend.text_index_build_count(), 1);
    assert_eq!(reopened_builds(&db, backend), 0);
}

#[test]
fn a_write_during_a_build_is_in_the_index_and_its_stamp() {
    let db = Database::new();
    let backend = Arc::new(db.open());
    write(&backend, "a", "alpha");
    let (resume, first) = paused_search(&backend, PausePoint::TextBuild);

    write(&backend, "b", "alpha beta");
    resume.send(()).unwrap();
    assert_eq!(first.join().unwrap(), ["a", "b"]);
    assert_eq!(backend.text_index_build_count(), 1);

    // Stamped with the revision of the data it holds: no rebuild now or
    // after a restart.
    assert_eq!(keys(&backend, "alpha"), ["a", "b"]);
    assert_eq!(backend.text_index_build_count(), 1);
    assert_eq!(reopened_builds(&db, backend), 0);
}

#[test]
fn a_write_after_the_build_still_leads_to_one_rebuild() {
    let db = Database::new();
    let backend = Arc::new(db.open());
    write(&backend, "a", "alpha");
    assert_eq!(keys(&backend, "alpha"), ["a"]);
    write(&backend, "b", "alpha beta");
    assert_eq!(keys(&backend, "alpha"), ["a", "b"]);
    assert_eq!(keys(&backend, "alpha"), ["a", "b"]);
    assert_eq!(backend.text_index_build_count(), 2);
    assert_eq!(reopened_builds(&db, backend), 0);
}
