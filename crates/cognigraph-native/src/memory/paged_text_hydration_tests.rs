//! A paged text search scores keys in an index built for one revision of the
//! collection and returns the documents of that same revision: a write that
//! lands after scoring and before the documents are read never puts a
//! document's new text under the score of its old text. The next search
//! sees the write.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use cognigraph_core::{SearchHit, TextSearchResult};
use serde_json::json;

use super::NativeBackend;
use super::paged_tests::{Database, Pause, PausePoint};

const ROWS: usize = 40;

fn key(i: usize) -> String {
    format!("k{i:02}")
}

fn seed(backend: &NativeBackend) {
    for i in 0..ROWS {
        backend
            .create_document_impl(
                "docs",
                json!({"_key": key(i), "text": format!("alpha row {i}")}),
            )
            .unwrap();
    }
}

fn search(backend: &NativeBackend) -> TextSearchResult {
    backend
        .text_search_impl("docs", "alpha", &["text".to_string()], ROWS)
        .unwrap()
}

fn replace(backend: &NativeBackend, key: &str, text: &str) {
    backend
        .replace_document_impl("docs", key, json!({"text": text}))
        .unwrap();
}

fn keys(hits: &[SearchHit]) -> Vec<String> {
    let mut keys: Vec<String> = hits
        .iter()
        .map(|hit| hit.document["_key"].as_str().unwrap().to_string())
        .collect();
    keys.sort();
    keys
}

/// Every returned document holds the term it was scored for.
fn assert_coherent(result: &TextSearchResult, label: &str) {
    for hit in &result.hits {
        let text = hit.document["text"].as_str().unwrap_or_default();
        assert!(
            text.contains("alpha"),
            "{label}: {} scored {} for `alpha` returned with text {text:?}",
            hit.document["_key"],
            hit.score
        );
    }
}

fn arm(backend: &NativeBackend, point: PausePoint) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (arrived_tx, arrived_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    *backend.paged_pause.lock().unwrap() = Some(Pause {
        point,
        arrived: arrived_tx,
        resume: resume_rx,
    });
    (arrived_rx, resume_tx)
}

/// A write run while the search is paused.
type Write = Box<dyn FnOnce(&NativeBackend) + Send>;

/// Runs a search on another thread; each time it reaches `point`, runs the
/// next of `writes`.
fn search_around(
    backend: &Arc<NativeBackend>,
    point: PausePoint,
    writes: Vec<Write>,
) -> TextSearchResult {
    let mut armed = Some(arm(backend, point));
    let searcher = backend.clone();
    let search = std::thread::spawn(move || search(&searcher));
    let count = writes.len();
    for (n, write) in writes.into_iter().enumerate() {
        let (arrived, resume) = armed.take().unwrap();
        arrived.recv_timeout(Duration::from_secs(10)).unwrap();
        write(backend);
        if n + 1 < count {
            // Pause it again at its next attempt, before letting it go.
            armed = Some(arm(backend, point));
        }
        resume.send(()).unwrap();
    }
    search.join().unwrap()
}

fn store(db: &Database) -> Arc<NativeBackend> {
    let backend = Arc::new(db.open_with_cache(0));
    seed(&backend);
    // Warm: the index for the seeded revision is built and cached.
    assert_eq!(search(&backend).hits.len(), ROWS);
    backend
}

#[test]
fn a_row_replaced_after_scoring_is_not_returned_under_its_old_score() {
    let db = Database::new();
    let backend = store(&db);
    let last = key(ROWS - 1);
    let during = search_around(
        &backend,
        PausePoint::TextScored,
        vec![Box::new(move |backend: &NativeBackend| {
            replace(backend, &last, "beta")
        })],
    );
    assert_coherent(&during, "during");
    assert_eq!(during.hits.len(), ROWS - 1);
    assert!(!keys(&during.hits).contains(&key(ROWS - 1)));
    let next = search(&backend);
    assert_coherent(&next, "next");
    assert_eq!(next.hits.len(), ROWS - 1);
}

#[test]
fn a_row_deleted_or_added_after_scoring_matches_the_returned_revision() {
    let db = Database::new();
    let backend = store(&db);
    let during = search_around(
        &backend,
        PausePoint::TextScored,
        vec![Box::new(|backend: &NativeBackend| {
            backend.delete_document_impl("docs", "k00").unwrap();
            backend
                .create_document_impl("docs", json!({"_key": "new", "text": "alpha new"}))
                .unwrap();
        })],
    );
    assert_coherent(&during, "during");
    let mut expected: Vec<String> = (1..ROWS).map(key).collect();
    expected.push("new".into());
    expected.sort();
    assert_eq!(keys(&during.hits), expected);
}

#[test]
fn writes_that_outrun_every_unlocked_attempt_still_give_one_revision() {
    let db = Database::new();
    let backend = store(&db);
    // A matching row loses the term before each attempt reads its hits.
    let writes: Vec<Write> = (0..super::derived::UNLOCKED_BUILD_ATTEMPTS)
        .map(|i| {
            let target = key(i);
            Box::new(move |backend: &NativeBackend| replace(backend, &target, "beta")) as Write
        })
        .collect();
    let during = search_around(&backend, PausePoint::TextScored, writes);
    assert_coherent(&during, "during");
    let expected: Vec<String> = (super::derived::UNLOCKED_BUILD_ATTEMPTS..ROWS)
        .map(key)
        .collect();
    assert_eq!(keys(&during.hits), expected);
    // The index it built last is kept: the next search builds none.
    let builds = backend.text_index_build_count();
    let next = search(&backend);
    assert_eq!(keys(&next.hits), expected);
    assert_eq!(backend.text_index_build_count(), builds);
}

#[test]
fn a_write_after_the_revision_check_does_not_reach_the_hits() {
    let db = Database::new();
    let backend = store(&db);
    let last = key(ROWS - 1);
    // The search has checked its snapshot's revision; the write lands
    // before it reads a single hit, and none of its hits shows it.
    let during = search_around(
        &backend,
        PausePoint::TextRead,
        vec![Box::new(move |backend: &NativeBackend| {
            replace(backend, &last, "beta")
        })],
    );
    assert_coherent(&during, "during");
    assert_eq!(during.hits.len(), ROWS);
    let next = search(&backend);
    assert_coherent(&next, "next");
    assert_eq!(next.hits.len(), ROWS - 1);
}

#[test]
fn a_write_during_a_build_is_never_stamped_on_the_older_rows() {
    let db = Database::new();
    let backend = Arc::new(db.open_with_cache(0));
    seed(&backend);
    let last = key(ROWS - 1);
    // No index yet: the search builds one, and the write lands while the
    // build scans the rows.
    let during = search_around(
        &backend,
        PausePoint::TextBuildRow,
        vec![Box::new(move |backend: &NativeBackend| {
            replace(backend, &last, "beta")
        })],
    );
    assert_coherent(&during, "during");
    assert_eq!(during.hits.len(), ROWS - 1);
}
