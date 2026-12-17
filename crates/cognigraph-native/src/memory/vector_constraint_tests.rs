//! A store written before index builds read the stored form can hold a
//! unique constraint over `embedding` without the entries of the rows it was
//! declared over, and rows that duplicate them. Opening it rebuilds those
//! entries from the stored rows and reports the duplicates.

use super::*;
use crate::storage::StoreOp;
use crate::{StorageMode, VectorMode};
use cognigraph_core::{CogniGraphError, GraphBackend, IndexType};
use serde_json::json;

fn embedding_unique() -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["embedding".into()],
        unique: true,
        sparse: true,
        name: Some("embedding_index".into()),
    }
}

/// Remove the entry `a` holds, on disk and in memory, as the earlier
/// resident build never wrote it.
fn forget_entry_of_a(backend: &NativeBackend) {
    let def = embedding_unique();
    let vk = value_key(&def, &json!({"embedding": [1, 2]})).unwrap();
    let mut state = backend.write_state().unwrap();
    backend
        .persist(
            &mut state,
            &[StoreOp::DeleteIndexEntry {
                collection: "items",
                index: "embedding_index",
                value_key: &vk,
            }],
        )
        .unwrap();
    state
        .unique
        .get_mut("items")
        .unwrap()
        .get_mut("embedding_index")
        .unwrap()
        .remove(&vk);
}

fn open(path: &std::path::Path, mode: &str) -> NativeBackend {
    match mode {
        "resident-embedded" => NativeBackend::open(path).unwrap(),
        "resident-sidecar" => {
            NativeBackend::open_with_modes(path, VectorMode::Sidecar, StorageMode::Resident, 0)
                .unwrap()
        }
        _ => NativeBackend::open_with_modes(path, VectorMode::Sidecar, StorageMode::Paged, 1024)
            .unwrap(),
    }
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-vector-constraint-{}",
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

const MODES: [&str; 3] = ["resident-embedded", "resident-sidecar", "paged-sidecar"];

async fn earlier_store(path: &std::path::Path, mode: &str, duplicate: bool) {
    let backend = open(path, mode);
    backend
        .create_document("items", json!({"_key": "a", "embedding": [1, 2]}))
        .await
        .unwrap();
    backend
        .ensure_index("items", &embedding_unique())
        .await
        .unwrap();
    forget_entry_of_a(&backend);
    if duplicate {
        backend
            .create_document("items", json!({"_key": "b", "embedding": [1, 2]}))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn reopening_rebuilds_missing_entries_so_the_constraint_holds() {
    for mode in MODES {
        let dir = TempDir::new();
        let path = dir.0.join("store.redb");
        earlier_store(&path, mode, false).await;
        for reopened in MODES {
            // Opening alone makes the constraint whole again.
            let backend = open(&path, reopened);
            let duplicate = backend
                .create_document("items", json!({"_key": "b", "embedding": [1, 2]}))
                .await;
            assert!(
                matches!(duplicate, Err(CogniGraphError::UniqueViolation { .. })),
                "{mode} reopened {reopened}: {duplicate:?}"
            );
            assert!(backend.verify_vector_constraints().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn reopening_reports_rows_that_already_duplicate_each_other() {
    for mode in MODES {
        let dir = TempDir::new();
        let path = dir.0.join("store.redb");
        earlier_store(&path, mode, true).await;
        let backend = open(&path, mode);
        assert_eq!(
            backend.verify_vector_constraints().unwrap(),
            [UniqueConflict {
                collection: "items".into(),
                index: "embedding_index".into(),
                keys: vec!["a".into(), "b".into()],
            }],
            "{mode}"
        );
        let third = backend
            .create_document("items", json!({"_key": "c", "embedding": [1, 2]}))
            .await;
        assert!(
            matches!(third, Err(CogniGraphError::UniqueViolation { .. })),
            "{mode}: {third:?}"
        );
    }
}
