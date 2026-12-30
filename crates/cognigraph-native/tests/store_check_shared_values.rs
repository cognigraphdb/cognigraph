//! The offline store check reports rows that share a value under a unique
//! index: the upgrade case, where a version that built a unique index over
//! `embedding` without the existing vectors let such rows be written. The
//! report names the collection, the index and the keys, reads every unique
//! index, leaves out non-unique and sparse-exempt rows and an index over the
//! `_vector` read marker (which holds nothing), and writes nothing.

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::repair::OfflineStore;
use cognigraph_native::{NativeBackend, StorageMode, UniqueConflict, VectorMode};
use redb::{Database, TableDefinition};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const DOCUMENTS: TableDefinition<'_, &str, &str> = TableDefinition::new("documents");
const INDEXES: TableDefinition<'_, &str, &str> = TableDefinition::new("indexes");
const MODES: [&str; 3] = ["resident-embedded", "resident-sidecar", "paged-sidecar"];

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-store-check-shared-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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

fn unique(name: &str, field: &str, sparse: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec![field.into()],
        unique: true,
        sparse,
        name: Some(name.into()),
    }
}

/// A clean store written through the backend in `mode`: unique indexes over
/// `embedding` (sparse) and `email`, a sparse unique `nick` no row holds, a
/// non-unique `tag` two rows share, and a second collection.
async fn clean_store(dir: &Path, mode: &str) -> PathBuf {
    let path = dir.join("data.redb");
    let backend = open(&path, mode);
    backend
        .ensure_collection("items", CollectionType::Document)
        .await
        .unwrap();
    for def in [
        unique("embedding_index", "embedding", true),
        unique("email_index", "email", false),
        unique("nick_index", "nick", true),
        IndexDef {
            index_type: IndexType::Persistent,
            fields: vec!["tag".into()],
            unique: false,
            sparse: false,
            name: Some("tag_index".into()),
        },
    ] {
        backend.ensure_index("items", &def).await.unwrap();
    }
    for (key, embedding, email) in [
        ("a", [1, 2], "a@example.test"),
        ("c", [3, 4], "c@example.test"),
    ] {
        backend
            .create_document(
                "items",
                json!({"_key": key, "embedding": embedding, "email": email, "tag": "same"}),
            )
            .await
            .unwrap();
    }
    backend
        .ensure_index("other", &unique("code_index", "code", false))
        .await
        .unwrap();
    backend
        .create_document(
            "other",
            json!({"_key": "x", "code": 1, "email": "a@example.test"}),
        )
        .await
        .unwrap();
    path
}

/// Write rows (and index definitions) as an earlier version could have left
/// them: straight into the tables, with no unique entries.
fn write_raw(path: &Path, documents: &[(&str, Value)], indexes: &[(&str, IndexDef)]) {
    let db = Database::create(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(DOCUMENTS).unwrap();
        for (composite, doc) in documents {
            table.insert(*composite, doc.to_string().as_str()).unwrap();
        }
        let mut table = txn.open_table(INDEXES).unwrap();
        for (composite, def) in indexes {
            table
                .insert(*composite, serde_json::to_string(def).unwrap().as_str())
                .unwrap();
        }
    }
    txn.commit().unwrap();
}

/// The upgrade case: `b` shares `a`'s embedding, `d` shares `a`'s email, `e`
/// shares both with `a` and `b`, `f` shares `c`'s email (and `other/x` holds
/// `a`'s email in a collection of its own); an index over `_vector` (which has no entries) is
/// declared non-sparse, as an earlier version accepted.
async fn store_with_shared_values(dir: &Path, mode: &str) -> PathBuf {
    let path = clean_store(dir, mode).await;
    write_raw(
        &path,
        &[
            (
                "items\u{0}b",
                json!({"_key": "b", "embedding": [1, 2], "email": "b@example.test"}),
            ),
            (
                "items\u{0}d",
                json!({"_key": "d", "embedding": [5, 6], "email": "a@example.test"}),
            ),
            (
                "items\u{0}e",
                json!({"_key": "e", "embedding": [1, 2], "email": "a@example.test"}),
            ),
            (
                "items\u{0}f",
                json!({"_key": "f", "embedding": [8, 9], "email": "c@example.test"}),
            ),
        ],
        &[(
            "items\u{0}marker_index",
            unique("marker_index", "_vector", false),
        )],
    );
    path
}

fn conflict(collection: &str, index: &str, keys: &[&str]) -> UniqueConflict {
    UniqueConflict {
        collection: collection.into(),
        index: index.into(),
        keys: keys.iter().map(|key| key.to_string()).collect(),
    }
}

#[tokio::test]
async fn rows_sharing_a_unique_value_are_reported_per_index() {
    for mode in MODES {
        let dir = TempDir::new();
        let path = store_with_shared_values(&dir.0, mode).await;
        let before = std::fs::read(&path).unwrap();
        let store = OfflineStore::open(&path).unwrap();
        assert_eq!(
            store.shared_unique_values().unwrap(),
            [
                conflict("items", "email_index", &["a", "d", "e"]),
                conflict("items", "email_index", &["c", "f"]),
                conflict("items", "embedding_index", &["a", "b", "e"]),
            ],
            "{mode}"
        );
        assert!(store.unreadable_rows().unwrap().is_empty(), "{mode}");
        drop(store);
        assert!(
            std::fs::read(&path).unwrap() == before,
            "{mode}: the check wrote the store"
        );
    }
}

#[tokio::test]
async fn the_server_open_names_the_same_embedding_rows() {
    for mode in MODES {
        let dir = TempDir::new();
        let path = store_with_shared_values(&dir.0, mode).await;
        let offline = OfflineStore::open(&path)
            .unwrap()
            .shared_unique_values()
            .unwrap();
        let opened = open(&path, mode).verify_vector_constraints().unwrap();
        assert_eq!(
            opened,
            [conflict("items", "embedding_index", &["a", "b", "e"])]
        );
        assert!(offline.contains(&opened[0]), "{mode}: {offline:?}");
    }
}

#[tokio::test]
async fn a_clean_store_reports_nothing() {
    for mode in MODES {
        let dir = TempDir::new();
        let path = clean_store(&dir.0, mode).await;
        let store = OfflineStore::open(&path).unwrap();
        assert_eq!(store.shared_unique_values().unwrap(), [], "{mode}");
    }
}

#[tokio::test]
async fn unreadable_rows_and_missing_fields_are_left_to_their_own_checks() {
    let dir = TempDir::new();
    let path = clean_store(&dir.0, "resident-embedded").await;
    write_raw(
        &path,
        &[],
        &[(
            "items\u{0}marker_index",
            unique("marker_index", "_vector", false),
        )],
    );
    // An unreadable row is listed by the unreadable-row check, not here; two
    // rows without `nick` are exempt from the sparse index.
    let db = Database::create(&path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(DOCUMENTS).unwrap();
        table
            .insert("items\u{0}broken", "{\"_key\":\"broken\",")
            .unwrap();
    }
    txn.commit().unwrap();
    drop(db);
    let store = OfflineStore::open(&path).unwrap();
    assert_eq!(store.shared_unique_values().unwrap(), []);
    assert_eq!(store.unreadable_rows().unwrap().len(), 1);
}

#[tokio::test]
async fn a_store_without_index_tables_reports_nothing() {
    let dir = TempDir::new();
    let path = dir.0.join("data.redb");
    let db = Database::create(&path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(DOCUMENTS).unwrap();
        table.insert("items\u{0}a", "{\"_key\":\"a\"}").unwrap();
    }
    txn.commit().unwrap();
    drop(db);
    let store = OfflineStore::open(&path).unwrap();
    assert_eq!(store.shared_unique_values().unwrap(), []);
}
