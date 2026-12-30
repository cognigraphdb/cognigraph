//! Offline repair of a store that holds a row the JSON parser cannot read:
//! the row is listed, its stored text can be taken out, and a copy of the
//! store without it opens in every persistent mode, with the row's unique
//! index entries gone and the others kept. The source store is not written,
//! and a store another process holds open is refused.

use cognigraph_core::{CogniGraphError, CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::repair::OfflineStore;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use redb::{Database, TableDefinition};
use serde_json::json;
use std::path::{Path, PathBuf};

const DOCUMENTS: TableDefinition<'_, &str, &str> = TableDefinition::new("documents");

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("cognigraph-store-repair-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn email_index() -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["email".into()],
        unique: true,
        sparse: false,
        name: None,
    }
}

/// Valid JSON nested past the parser's recursion limit, as a version without
/// the depth limit could store it.
fn too_deep_text() -> String {
    let levels = 140;
    format!(
        "{{\"_key\":\"bad\",\"email\":\"bad@example.test\",\"n\":{}1{}}}",
        "{\"n\":".repeat(levels),
        "}".repeat(levels)
    )
}

/// A store with a unique index, a readable row and a row rewritten to text
/// the parser cannot read, as an older version could leave it.
async fn store_with_unreadable_row(dir: &Path) -> PathBuf {
    let path = dir.join("data.redb");
    {
        let backend = NativeBackend::open(&path).unwrap();
        backend
            .ensure_collection("docs", CollectionType::Document)
            .await
            .unwrap();
        backend.ensure_index("docs", &email_index()).await.unwrap();
        for (key, email) in [("ok", "ok@example.test"), ("bad", "bad@example.test")] {
            backend
                .create_document("docs", json!({ "_key": key, "email": email }))
                .await
                .unwrap();
        }
    }
    let db = Database::create(&path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut documents = txn.open_table(DOCUMENTS).unwrap();
        documents
            .insert("docs\u{0}bad", too_deep_text().as_str())
            .unwrap();
    }
    txn.commit().unwrap();
    path
}

fn empty_file(path: &Path) -> PathBuf {
    std::fs::File::create(path).unwrap();
    path.to_path_buf()
}

fn open(path: &Path, mode: &str) -> NativeBackend {
    match mode {
        "resident-embedded" => NativeBackend::open(path).unwrap(),
        "resident-sidecar" => {
            NativeBackend::open_with_modes(path, VectorMode::Sidecar, StorageMode::Resident, 0)
                .unwrap()
        }
        "paged-sidecar" => {
            NativeBackend::open_with_modes(path, VectorMode::Sidecar, StorageMode::Paged, 1024)
                .unwrap()
        }
        other => panic!("unknown mode {other}"),
    }
}

#[tokio::test]
async fn the_unreadable_row_is_listed_and_its_text_handed_out() {
    let dir = TempDir::new();
    let path = store_with_unreadable_row(&dir.0).await;
    let error = NativeBackend::open(&path)
        .err()
        .expect("the store fails closed")
        .to_string();
    assert!(error.contains("`docs/bad`"), "{error}");

    let store = OfflineStore::open(&path).unwrap();
    let rows = store.unreadable_rows().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].collection.as_str(), rows[0].key.as_str()),
        ("docs", "bad")
    );
    assert_eq!(rows[0].bytes, too_deep_text().len());
    assert!(
        rows[0].error.contains("recursion limit"),
        "{}",
        rows[0].error
    );
    assert_eq!(store.raw_row("docs", "bad").unwrap(), Some(too_deep_text()));
    assert!(
        store
            .raw_row("docs", "ok")
            .unwrap()
            .unwrap()
            .contains("ok@example.test")
    );
    assert_eq!(store.raw_row("docs", "absent").unwrap(), None);
    assert_eq!(store.raw_row("nowhere", "bad").unwrap(), None);
}

#[tokio::test]
async fn the_copy_without_the_row_opens_in_every_persistent_mode() {
    let dir = TempDir::new();
    let path = store_with_unreadable_row(&dir.0).await;
    for mode in ["resident-embedded", "resident-sidecar", "paged-sidecar"] {
        let target = empty_file(&dir.0.join(format!("repaired-{mode}.redb")));
        {
            let store = OfflineStore::open(&path).unwrap();
            store.write_without(&path, &target, "docs", "bad").unwrap();
            // The source still holds the row: only the copy changed.
            assert_eq!(store.unreadable_rows().unwrap().len(), 1, "{mode}");
        }
        let backend = open(&target, mode);
        assert!(
            backend.get_document("docs", "ok").await.unwrap().is_some(),
            "{mode}"
        );
        assert_eq!(
            backend.get_document("docs", "bad").await.unwrap(),
            None,
            "{mode}"
        );
        // The removed row's unique entry is gone; the kept row's still holds.
        backend
            .create_document(
                "docs",
                json!({ "_key": "again", "email": "bad@example.test" }),
            )
            .await
            .unwrap_or_else(|e| panic!("{mode}: {e}"));
        let duplicate = backend
            .create_document(
                "docs",
                json!({ "_key": "twin", "email": "ok@example.test" }),
            )
            .await;
        assert!(duplicate.is_err(), "{mode}: the kept row's entry was lost");
        drop(backend);
        let reopened = OfflineStore::open(&target).unwrap();
        assert_eq!(reopened.unreadable_rows().unwrap(), Vec::new(), "{mode}");
    }
}

#[tokio::test]
async fn a_readable_or_absent_row_is_not_removed() {
    let dir = TempDir::new();
    let path = store_with_unreadable_row(&dir.0).await;
    let store = OfflineStore::open(&path).unwrap();
    let target = empty_file(&dir.0.join("copy.redb"));
    let readable = store
        .write_without(&path, &target, "docs", "ok")
        .unwrap_err();
    assert!(
        matches!(readable, CogniGraphError::ValidationError(_)),
        "{readable}"
    );
    assert!(readable.to_string().contains("can be read"), "{readable}");
    let absent = store
        .write_without(&path, &target, "docs", "nope")
        .unwrap_err();
    assert!(
        matches!(absent, CogniGraphError::DocumentNotFound { .. }),
        "{absent}"
    );
    assert_eq!(
        std::fs::metadata(&target).unwrap().len(),
        0,
        "nothing was written"
    );
}

#[tokio::test]
async fn a_store_held_open_is_refused() {
    let dir = TempDir::new();
    let path = dir.0.join("held.redb");
    let _server = NativeBackend::open(&path).unwrap();
    let error = OfflineStore::open(&path)
        .err()
        .expect("refused")
        .to_string();
    assert!(error.contains("open in another process"), "{error}");
}

#[test]
fn a_missing_store_is_refused_and_not_created() {
    let dir = TempDir::new();
    let path = dir.0.join("absent.redb");
    let error = OfflineStore::open(&path)
        .err()
        .expect("refused")
        .to_string();
    assert!(error.contains("is not a store file"), "{error}");
    assert!(!path.exists());
}

#[tokio::test]
async fn the_source_file_is_not_written() {
    let dir = TempDir::new();
    let path = store_with_unreadable_row(&dir.0).await;
    let before = std::fs::read(&path).unwrap();
    let target = empty_file(&dir.0.join("copy.redb"));
    {
        let store = OfflineStore::open(&path).unwrap();
        store.unreadable_rows().unwrap();
        store.raw_row("docs", "bad").unwrap();
        store.write_without(&path, &target, "docs", "bad").unwrap();
    }
    assert!(
        std::fs::read(&path).unwrap() == before,
        "the source changed"
    );
}

#[tokio::test]
async fn a_server_cannot_open_the_store_during_repair() {
    let dir = TempDir::new();
    let path = store_with_unreadable_row(&dir.0).await;
    let store = OfflineStore::open(&path).unwrap();
    let opened =
        NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 1024);
    assert!(opened.is_err(), "a writer opened the store under repair");
    drop(store);
}

/// The bytes a store has on disk while a writer holds it open, as a server
/// killed at that moment leaves them: the next open has to recover it.
fn crash_image(path: &Path, image: &Path) {
    let writer = Database::open(path).unwrap();
    std::fs::copy(path, image).unwrap();
    drop(writer);
}

#[tokio::test]
async fn a_store_left_by_a_killed_server_is_recovered_then_repaired() {
    let dir = TempDir::new();
    let path = store_with_unreadable_row(&dir.0).await;
    let image = dir.0.join("crashed.redb");
    crash_image(&path, &image);
    assert!(
        redb::Builder::new().open_read_only(&image).is_err(),
        "the image needs recovery"
    );
    let store = OfflineStore::open(&image).unwrap();
    assert!(store.recovered());
    assert_eq!(store.unreadable_rows().unwrap().len(), 1);
    let target = empty_file(&dir.0.join("repaired.redb"));
    store.write_without(&image, &target, "docs", "bad").unwrap();
    drop(store);
    let backend = open(&target, "paged-sidecar");
    assert!(backend.get_document("docs", "ok").await.unwrap().is_some());
    assert_eq!(backend.get_document("docs", "bad").await.unwrap(), None);
    drop(backend);
    let clean = OfflineStore::open(&path).unwrap();
    assert!(!clean.recovered());
}

#[tokio::test]
async fn the_collections_that_have_documents_are_told_without_a_server() {
    let dir = TempDir::new();
    let path = dir.0.join("data.redb");
    let backend = NativeBackend::open(&path).unwrap();
    // Names that start alike, and one that sorts between the rows of another.
    for name in ["a", "ab", "a\u{1}", "a\u{1}b", "b", "ż"] {
        for n in 0..3 {
            let doc = json!({"_key": format!("k{n}"), "embedding": [n]});
            backend.create_document(name, doc).await.unwrap();
        }
    }
    backend
        .ensure_collection("empty", CollectionType::Document)
        .await
        .unwrap();
    drop(backend);
    let store = OfflineStore::open(&path).unwrap();
    let names = store.collections_with_documents().unwrap();
    assert_eq!(names, ["a", "a\u{1}", "a\u{1}b", "ab", "b", "ż"]);
    drop(store);

    let other = dir.0.join("other.redb");
    drop(Database::create(&other).unwrap());
    let store = OfflineStore::open(&other).unwrap();
    assert!(store.collections_with_documents().unwrap().is_empty());
}
