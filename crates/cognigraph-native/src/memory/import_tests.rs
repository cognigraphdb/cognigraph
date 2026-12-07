use cognigraph_core::GraphBackend;
use serde_json::json;
use uuid::Uuid;

use super::super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-import-commit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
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

fn snapshot() -> serde_json::Value {
    let docs = |prefix: &str| {
        (0..50)
            .map(|i| (format!("{prefix}{i}"), json!({"n": i})))
            .collect::<serde_json::Map<_, _>>()
    };
    json!({"collections": {
        "a": {"type": "document", "documents": docs("a"),
              "indexes": [{"index_type": "persistent", "fields": ["n"], "unique": true}]},
        "b": {"type": "document", "documents": docs("b")},
        "e": {"type": "edge", "documents": {"x": {"_from": "a/a0", "_to": "b/b0"}}}
    }})
}

#[test]
fn a_whole_snapshot_is_one_commit() {
    for storage in [StorageMode::Resident, StorageMode::Paged] {
        let dir = TempDir::new();
        let backend = NativeBackend::open_with_modes(
            dir.0.join("db.redb"),
            VectorMode::Sidecar,
            storage,
            4096,
        )
        .unwrap();
        let store = backend.store.as_ref().unwrap();
        let before = store.data_generation().unwrap();

        block(backend.import_snapshot(&snapshot())).unwrap();

        assert_eq!(store.data_generation().unwrap(), before + 1, "{storage:?}");
        assert_eq!(block(backend.list_collections()).unwrap().len(), 3);
    }
}

#[test]
fn a_refused_import_leaves_no_staged_definition_behind() {
    let backend = NativeBackend::new();
    let mut bad = snapshot();
    // Two rows of the import share a value of the new unique index, found
    // only after the definition is staged.
    bad["collections"]["a"]["documents"]["a1"] = json!({"n": 0});

    block(backend.import_snapshot(&bad)).unwrap_err();

    let state = backend.read_state().unwrap();
    assert!(state.indexes.is_empty(), "{:?}", state.indexes);
    assert!(state.unique.is_empty(), "{:?}", state.unique);
    assert!(state.collection_types.is_empty());
}
