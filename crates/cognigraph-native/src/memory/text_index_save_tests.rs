//! Saving text index copies in the background: what is put in place, what
//! is discarded, and that a search never waits for or fails because of a
//! save.

use std::sync::mpsc;
use std::time::Duration;

use cognigraph_core::GraphBackend;

use super::NativeBackend;
use super::derivative_tests::{TempDir, block, seed, text_a, write_a};
use super::paged_tests::{Pause, PausePoint};

/// Entries beside the store that are text index directories or their
/// half-written copies.
fn text_index_entries(dir: &TempDir) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&dir.0)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tantivy"))
        .collect();
    names.sort();
    names
}

#[cfg(unix)]
#[test]
fn a_text_search_answers_when_its_saved_copy_cannot_be_written() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new();
    let backend = dir.backend(true);
    seed(&backend, 10);
    let set =
        |mode| std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(mode)).unwrap();
    set(0o555);
    // Root ignores directory permissions; there is nothing to show then.
    if std::fs::create_dir(dir.0.join("probe")).is_ok() {
        set(0o755);
        eprintln!("skipped: directory permissions are not enforced for this user");
        return;
    }
    let found = backend
        .text_search_impl("a", "alpha", &["text".to_string()], 1000)
        .map(|result| result.hits.len());
    set(0o755);
    assert_eq!(
        found.expect("the search must not depend on saving its index"),
        10
    );
}

#[test]
fn a_half_written_text_index_copy_is_removed_when_the_store_opens() {
    let dir = TempDir::new();
    {
        let backend = dir.backend(true);
        seed(&backend, 3);
    }
    let leftover = dir
        .0
        .join(format!("db.redb.{}.tantivy.tmp", "0".repeat(64)));
    std::fs::create_dir_all(&leftover).unwrap();
    std::fs::write(leftover.join("meta.json"), "{}").unwrap();
    let _reopened = dir.backend(true);
    assert!(!leftover.exists(), "{:?}", text_index_entries(&dir));
}

#[test]
fn a_save_held_while_its_collection_is_dropped_is_not_put_in_place() {
    let dir = TempDir::new();
    let backend = dir.backend(true);
    seed(&backend, 10);
    let (arrived_tx, arrived_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    backend.text_index_saves.pause(Pause {
        point: PausePoint::TextSave,
        arrived: arrived_tx,
        resume: resume_rx,
    });
    // The search answers while its save is held.
    assert_eq!(text_a(&backend).len(), 10);
    arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    block(backend.drop_collection("a")).unwrap();
    resume_tx.send(()).unwrap();
    backend.text_index_saves.flush();
    assert_eq!(text_index_entries(&dir), Vec::<String>::new());
}

#[test]
fn a_held_save_is_put_in_place_once_released_and_opens_after_restart() {
    let dir = TempDir::new();
    {
        let backend = dir.backend(true);
        seed(&backend, 10);
        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        backend.text_index_saves.pause(Pause {
            point: PausePoint::TextSave,
            arrived: arrived_tx,
            resume: resume_rx,
        });
        assert_eq!(text_a(&backend).len(), 10);
        arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        // Nothing is in place while the save is held: only its copy.
        let held = text_index_entries(&dir);
        assert_eq!(held.len(), 1, "{held:?}");
        assert!(held[0].ends_with(".tantivy.tmp"), "{held:?}");
        resume_tx.send(()).unwrap();
        backend.text_index_saves.flush();
        let saved = text_index_entries(&dir);
        assert_eq!(saved.len(), 1, "{saved:?}");
        assert!(saved[0].ends_with(".tantivy"), "{saved:?}");
    }
    let reopened = dir.backend(true);
    assert_eq!(text_a(&reopened).len(), 10);
    assert_eq!(
        reopened.text_index_build_count(),
        0,
        "the saved copy was rebuilt"
    );
}

#[test]
fn newer_builds_during_a_held_save_leave_the_newest_copy_in_place() {
    let dir = TempDir::new();
    {
        let backend = dir.backend(true);
        seed(&backend, 10);
        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        backend.text_index_saves.pause(Pause {
            point: PausePoint::TextSave,
            arrived: arrived_tx,
            resume: resume_rx,
        });
        assert_eq!(text_a(&backend).len(), 10);
        arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        // Two more revisions are built and queued behind the held save.
        write_a(&backend, "a-later-1", 60);
        assert_eq!(text_a(&backend).len(), 11);
        write_a(&backend, "a-later-2", 61);
        assert_eq!(text_a(&backend).len(), 12);
        resume_tx.send(()).unwrap();
        backend.flush_text_index_saves();
        assert_eq!(
            text_index_entries(&dir).len(),
            1,
            "{:?}",
            text_index_entries(&dir)
        );
    }
    let reopened = dir.backend(true);
    assert_eq!(text_a(&reopened).len(), 12);
    assert_eq!(
        reopened.text_index_build_count(),
        0,
        "the newest copy was not saved"
    );
}

/// Wait up to ten seconds for the backend's text index saves to finish. On
/// a timeout the backend is leaked rather than dropped, because dropping it
/// waits for the saves without a limit.
fn saves_settle(backend: NativeBackend) -> NativeBackend {
    if backend
        .text_index_saves
        .flush_within(Duration::from_secs(10))
    {
        return backend;
    }
    std::mem::forget(backend);
    panic!("a text index save is still counted as running");
}

#[test]
fn a_save_that_panics_leaves_close_and_later_saves_working() {
    let dir = TempDir::new();
    {
        let backend = dir.backend(true);
        seed(&backend, 10);
        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        backend.text_index_saves.pause(Pause {
            point: PausePoint::TextSave,
            arrived: arrived_tx,
            resume: resume_rx,
        });
        assert_eq!(text_a(&backend).len(), 10);
        arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        // The held save is never released, so it panics.
        drop(resume_tx);
        let backend = saves_settle(backend);
        // A later build of the same index is still saved.
        write_a(&backend, "a-later", 60);
        assert_eq!(text_a(&backend).len(), 11);
        let _backend = saves_settle(backend);
        let entries = text_index_entries(&dir);
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert!(entries[0].ends_with(".tantivy"), "{entries:?}");
    }
    let reopened = dir.backend(true);
    assert_eq!(text_a(&reopened).len(), 11);
    assert_eq!(
        reopened.text_index_build_count(),
        0,
        "the later copy was not saved"
    );
}
