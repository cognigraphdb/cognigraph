//! A store written before unique indexes over `embedding` read the stored
//! vectors can hold two rows with the same value under such an index. Opening
//! it reports them; from then on the value stays reserved until its last
//! holder leaves, whichever holder leaves first and whether it leaves by a
//! direct write or inside an atomic batch. A refused write changes nothing,
//! and the value is free again once no row holds it.

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionType, GraphBackend, IndexDef, IndexType,
};
use cognigraph_native::repair::OfflineStore;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use redb::{Database, TableDefinition};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const DOCUMENTS: TableDefinition<'_, &str, &str> = TableDefinition::new("documents");
const MODES: [&str; 3] = ["resident-embedded", "resident-sidecar", "paged-sidecar"];

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-unique-shared-holders-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn store(&self) -> PathBuf {
        self.0.join("data.redb")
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

/// `b` written through the backend under a sparse unique index over
/// `embedding`, then `a` with the same embedding put straight into the row
/// table, as an earlier resident build could leave it. Returns the store
/// reopened, with both rows holding `[1,2]`.
async fn legacy_store(dir: &TempDir, mode: &str) -> NativeBackend {
    legacy_store_with(dir, mode, &["a"]).await
}

/// As [`legacy_store`], with `forged` rows holding `[1,2]` beside `b`.
async fn legacy_store_with(dir: &TempDir, mode: &str, forged: &[&str]) -> NativeBackend {
    let path = dir.store();
    {
        let backend = open(&path, mode);
        backend
            .ensure_collection("items", CollectionType::Document)
            .await
            .unwrap();
        backend
            .ensure_index(
                "items",
                &IndexDef {
                    index_type: IndexType::Persistent,
                    fields: vec!["embedding".into()],
                    unique: true,
                    sparse: true,
                    name: Some("embedding_index".into()),
                },
            )
            .await
            .unwrap();
        backend
            .create_document("items", json!({"_key": "b", "embedding": [1, 2]}))
            .await
            .unwrap();
    }
    {
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(DOCUMENTS).unwrap();
            for key in forged {
                table
                    .insert(
                        format!("items\u{0}{key}").as_str(),
                        json!({"_key": key, "embedding": [1, 2]})
                            .to_string()
                            .as_str(),
                    )
                    .unwrap();
            }
        }
        txn.commit().unwrap();
    }
    open(&path, mode)
}

fn c() -> Value {
    json!({"_key": "c", "embedding": [1, 2]})
}

fn is_violation<T: std::fmt::Debug>(result: &cognigraph_core::Result<T>) -> bool {
    matches!(result, Err(CogniGraphError::UniqueViolation { .. }))
}

async fn keys(backend: &NativeBackend) -> Vec<String> {
    let mut keys: Vec<String> = backend
        .list_documents("items", None, None)
        .await
        .unwrap()
        .iter()
        .map(|doc| doc["_key"].as_str().unwrap().to_string())
        .collect();
    keys.sort();
    keys
}

/// The keys the offline check reports as sharing a value, with the store
/// closed.
fn offline_conflicts(path: &Path) -> Vec<Vec<String>> {
    OfflineStore::open(path)
        .unwrap()
        .shared_unique_values()
        .unwrap()
        .into_iter()
        .map(|conflict| conflict.keys)
        .collect()
}

#[derive(Clone, Copy, Debug)]
enum Leave {
    Delete,
    Update,
}

fn leave_op(leave: Leave, key: &str) -> BatchOp {
    match leave {
        Leave::Delete => BatchOp::Delete {
            collection: "items".into(),
            key: key.into(),
        },
        Leave::Update => BatchOp::Update {
            collection: "items".into(),
            key: key.into(),
            merge: json!({"embedding": [3, 4]}),
        },
    }
}

async fn leave_directly(backend: &NativeBackend, leave: Leave, key: &str) {
    match leave {
        Leave::Delete => assert!(backend.delete_document("items", key).await.unwrap()),
        Leave::Update => {
            backend
                .update_document("items", key, json!({"embedding": [3, 4]}))
                .await
                .unwrap();
        }
    }
}

/// The keys left in `items` after `departing` leaves by `leave`.
fn after(leave: Leave, departing: &str) -> Vec<String> {
    match leave {
        Leave::Delete => ["a", "b"]
            .into_iter()
            .filter(|key| *key != departing)
            .map(str::to_string)
            .collect(),
        Leave::Update => vec!["a".into(), "b".into()],
    }
}

#[tokio::test]
async fn a_direct_write_by_either_holder_keeps_the_value_reserved() {
    for mode in MODES {
        for departing in ["a", "b"] {
            let remaining = if departing == "a" { "b" } else { "a" };
            for leave in [Leave::Delete, Leave::Update] {
                let case = format!("{mode} {departing} {leave:?}");
                let dir = TempDir::new();
                let backend = legacy_store(&dir, mode).await;
                assert!(
                    is_violation(&backend.create_document("items", c()).await),
                    "{case}: a duplicate is refused after open"
                );
                leave_directly(&backend, leave, departing).await;
                assert!(
                    is_violation(&backend.create_document("items", c()).await),
                    "{case}: `{remaining}` still holds the value"
                );
                assert_eq!(keys(&backend).await, after(leave, departing), "{case}");
                drop(backend);
                assert!(
                    offline_conflicts(&dir.store()).is_empty(),
                    "{case}: no row shares a value once one holder left"
                );
                let backend = open(&dir.store(), mode);
                assert!(
                    is_violation(&backend.create_document("items", c()).await),
                    "{case}: still refused after reopen"
                );
                assert!(backend.delete_document("items", remaining).await.unwrap());
                backend
                    .create_document("items", c())
                    .await
                    .unwrap_or_else(|e| panic!("{case}: the value is free again: {e}"));
            }
        }
    }
}

#[tokio::test]
async fn a_batch_that_changes_either_holder_cannot_add_a_duplicate() {
    for mode in MODES {
        for departing in ["a", "b"] {
            for leave in [Leave::Delete, Leave::Update] {
                let case = format!("{mode} {departing} {leave:?}");
                let dir = TempDir::new();
                let backend = legacy_store(&dir, mode).await;
                let result = backend
                    .execute_batch(vec![
                        leave_op(leave, departing),
                        BatchOp::Insert {
                            collection: "items".into(),
                            doc: c(),
                        },
                    ])
                    .await;
                assert!(is_violation(&result), "{case}: {result:?}");
                assert_eq!(keys(&backend).await, ["a", "b"], "{case}: nothing written");
                drop(backend);
                assert_eq!(
                    offline_conflicts(&dir.store()),
                    [vec!["a".to_string(), "b".to_string()]],
                    "{case}: both holders unchanged, nothing added"
                );
                let backend = open(&dir.store(), mode);
                assert!(
                    is_violation(&backend.create_document("items", c()).await),
                    "{case}: still refused after reopen"
                );
            }
        }
    }
}

#[tokio::test]
async fn a_batch_that_removes_every_holder_frees_the_value() {
    for mode in MODES {
        for first in ["a", "b"] {
            let second = if first == "a" { "b" } else { "a" };
            let dir = TempDir::new();
            let backend = legacy_store(&dir, mode).await;
            backend
                .execute_batch(vec![
                    leave_op(Leave::Update, first),
                    leave_op(Leave::Delete, second),
                    BatchOp::Insert {
                        collection: "items".into(),
                        doc: c(),
                    },
                ])
                .await
                .unwrap_or_else(|e| panic!("{mode} {first}: {e}"));
            assert_eq!(keys(&backend).await, [first, "c"], "{mode} {first}");
            assert!(
                is_violation(
                    &backend
                        .create_document("items", json!({"_key": "d", "embedding": [1, 2]}))
                        .await
                ),
                "{mode} {first}: `c` holds the value now"
            );
        }
    }
}

#[tokio::test]
async fn a_holder_may_rewrite_its_own_value_and_keeps_it_reserved() {
    for mode in MODES {
        for writer in ["a", "b"] {
            let other = if writer == "a" { "b" } else { "a" };
            let case = format!("{mode} {writer}");
            let dir = TempDir::new();
            let backend = legacy_store(&dir, mode).await;
            backend
                .update_document("items", writer, json!({"note": 1}))
                .await
                .unwrap_or_else(|e| panic!("{case}: a holder keeps its own value: {e}"));
            assert!(
                is_violation(&backend.create_document("items", c()).await),
                "{case}"
            );
            assert!(backend.delete_document("items", other).await.unwrap());
            assert!(
                is_violation(&backend.create_document("items", c()).await),
                "{case}: `{writer}` still holds the value"
            );
            assert!(backend.delete_document("items", writer).await.unwrap());
            backend
                .create_document("items", c())
                .await
                .unwrap_or_else(|e| panic!("{case}: the value is free again: {e}"));
        }
    }
}

#[tokio::test]
async fn a_rewritten_holder_leaving_first_keeps_the_value_for_the_other() {
    for mode in MODES {
        for writer in ["a", "b"] {
            let other = if writer == "a" { "b" } else { "a" };
            let case = format!("{mode} {writer}");
            let dir = TempDir::new();
            let backend = legacy_store(&dir, mode).await;
            backend
                .update_document("items", writer, json!({"note": 1}))
                .await
                .unwrap_or_else(|e| panic!("{case}: {e}"));
            assert!(backend.delete_document("items", writer).await.unwrap());
            assert!(
                is_violation(&backend.create_document("items", c()).await),
                "{case}: `{other}` still holds the value"
            );
        }
    }
}

#[tokio::test]
async fn three_holders_keep_the_value_until_the_last_leaves() {
    for mode in MODES {
        for order in [["a", "b", "d"], ["d", "b", "a"], ["b", "a", "d"]] {
            let case = format!("{mode} {order:?}");
            let dir = TempDir::new();
            let backend = legacy_store_with(&dir, mode, &["a", "d"]).await;
            for (left, key) in order.iter().enumerate() {
                assert!(
                    is_violation(&backend.create_document("items", c()).await),
                    "{case}: {left} left, {} remain",
                    3 - left
                );
                assert!(backend.delete_document("items", key).await.unwrap());
            }
            backend
                .create_document("items", c())
                .await
                .unwrap_or_else(|e| panic!("{case}: the value is free again: {e}"));
        }
    }
}

#[tokio::test]
async fn dropping_the_index_or_the_collection_forgets_its_holders() {
    let index = IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["embedding".into()],
        unique: true,
        sparse: true,
        name: Some("embedding_index".into()),
    };
    for mode in MODES {
        // The index dropped, one holder removed and the index declared
        // again over the one left: a value it frees is free.
        let dir = TempDir::new();
        let backend = legacy_store(&dir, mode).await;
        assert!(
            backend
                .drop_index("items", "embedding_index")
                .await
                .unwrap()
        );
        assert!(backend.delete_document("items", "a").await.unwrap());
        backend.ensure_index("items", &index).await.unwrap();
        assert!(backend.delete_document("items", "b").await.unwrap());
        backend
            .create_document("items", c())
            .await
            .unwrap_or_else(|e| panic!("{mode} index: {e}"));
        // The collection dropped and made again: the old holders are gone.
        let dir = TempDir::new();
        let backend = legacy_store(&dir, mode).await;
        backend.drop_collection("items").await.unwrap();
        backend
            .ensure_collection("items", CollectionType::Document)
            .await
            .unwrap();
        backend.ensure_index("items", &index).await.unwrap();
        backend
            .create_document("items", json!({"_key": "b", "embedding": [1, 2]}))
            .await
            .unwrap();
        assert!(backend.delete_document("items", "b").await.unwrap());
        backend
            .create_document("items", c())
            .await
            .unwrap_or_else(|e| panic!("{mode} collection: {e}"));
    }
}
