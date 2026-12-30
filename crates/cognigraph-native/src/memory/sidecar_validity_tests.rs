use crate::storage_rows::VectorWrite;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cognigraph_core::{GraphBackend, VectorSearchOpts};
use serde_json::json;
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-sidecar-validity-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn open(&self, storage: StorageMode) -> NativeBackend {
        NativeBackend::open_with_modes(self.0.join("db.redb"), VectorMode::Sidecar, storage, 4096)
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

fn opts() -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit: 3,
        model_name: None,
        filter: Vec::new(),
    }
}

#[test]
fn dropping_a_collection_that_does_not_exist_commits_nothing() {
    for storage in [StorageMode::Resident, StorageMode::Paged] {
        let dir = TempDir::new();
        let backend = dir.open(storage);
        block(backend.create_document("a", json!({"_key": "x"}))).unwrap();
        let store = backend.store.as_ref().unwrap();
        let (generation, revision) = (
            store.data_generation().unwrap(),
            store.data_revision().unwrap(),
        );

        block(backend.drop_collection("absent")).unwrap();

        assert_eq!(store.data_generation().unwrap(), generation, "{storage:?}");
        assert_eq!(store.data_revision().unwrap(), revision, "{storage:?}");
    }
}

#[test]
fn a_current_sidecar_reopens_without_reading_the_collection() {
    for storage in [StorageMode::Resident, StorageMode::Paged] {
        let dir = TempDir::new();
        {
            let backend = dir.open(storage);
            for i in 0..10 {
                let embedding = [i as f64, 1.0];
                block(backend.create_document(
                    "a",
                    json!({"_key": format!("k{i}"), "embedding": embedding}),
                ))
                .unwrap();
            }
            block(backend.vector_search("a", &[1.0, 1.0], &opts())).unwrap();
        }
        let backend = dir.open(storage);
        let store = backend.store.as_ref().unwrap();
        let before = store.document_scans.load(Ordering::Relaxed);
        let hits = block(backend.vector_search("a", &[9.0, 1.0], &opts())).unwrap();
        assert_eq!(hits[0].document["_key"], json!("k9"), "{storage:?}");
        assert_eq!(backend.sidecar_rebuild_count(), 0, "{storage:?}");
        assert_eq!(
            store.document_scans.load(Ordering::Relaxed),
            before,
            "{storage:?}: opening a current sidecar read the whole collection"
        );
    }
}

#[test]
fn a_collection_the_catalog_does_not_name_is_still_dropped() {
    for storage in [StorageMode::Resident, StorageMode::Paged] {
        let dir = TempDir::new();
        // Rows written straight to the store, as an older store may hold
        // them: documents without a catalog row.
        {
            let store = crate::storage::RedbStore::open(&dir.0.join("db.redb")).unwrap();
            store
                .apply(&[crate::storage::StoreOp::PutDocument {
                    collection: "loose",
                    key: "k",
                    doc: &json!({"_key": "k"}),
                    vector: VectorWrite::Given,
                }])
                .unwrap();
        }
        let backend = dir.open(storage);
        assert!(block(backend.get_document("loose", "k")).unwrap().is_some());

        block(backend.drop_collection("loose")).unwrap();

        assert_eq!(
            block(backend.get_document("loose", "k")).unwrap(),
            None,
            "{storage:?}"
        );
        drop(backend);
        let reopened = dir.open(storage);
        assert_eq!(
            block(reopened.get_document("loose", "k")).unwrap(),
            None,
            "{storage:?}"
        );
    }
}

#[test]
fn a_collection_holding_only_index_definitions_is_still_dropped() {
    let dir = TempDir::new();
    let backend = dir.open(StorageMode::Paged);
    let def = cognigraph_core::IndexDef {
        index_type: cognigraph_core::IndexType::Persistent,
        fields: vec!["tag".into()],
        unique: false,
        sparse: false,
        name: None,
    };
    block(backend.ensure_index("planned", &def)).unwrap();
    assert_eq!(block(backend.list_indexes("planned")).unwrap().len(), 1);

    block(backend.drop_collection("planned")).unwrap();

    assert!(block(backend.list_indexes("planned")).unwrap().is_empty());
}
