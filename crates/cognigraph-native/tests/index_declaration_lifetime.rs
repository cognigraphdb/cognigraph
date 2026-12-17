//! A collection created by declaring an index on it is an ordinary empty
//! collection in every storage mode: an export carries it with its
//! declaration, an import into a fresh store restores both, and a reopened
//! store still holds both.

use cognigraph_core::{GraphBackend, IndexDef, IndexType};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn declaration() -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["x".into()],
        unique: false,
        sparse: false,
        name: None,
    }
}

/// `ghost` exists, empty, as a document collection declaring `x_idx`.
async fn holds_the_declared_collection(backend: &NativeBackend, what: &str) {
    let listed = backend.list_collections().await.unwrap();
    let entry = listed.iter().find(|info| info.name == "ghost");
    assert_eq!(
        entry.map(|info| (info.collection_type.as_str(), info.count)),
        Some(("document", 0)),
        "{what}: catalog"
    );
    let names: Vec<Option<String>> = backend
        .list_indexes("ghost")
        .await
        .unwrap()
        .into_iter()
        .map(|def| def.name)
        .collect();
    assert_eq!(names, [Some("x_idx".to_string())], "{what}: declarations");
    assert!(
        backend
            .list_documents("ghost", None, None)
            .await
            .unwrap()
            .is_empty(),
        "{what}: documents"
    );
}

async fn check(backend: NativeBackend, reopen: Option<&dyn Fn() -> NativeBackend>, mode: &str) {
    backend.ensure_index("ghost", &declaration()).await.unwrap();
    holds_the_declared_collection(&backend, &format!("{mode}, declared")).await;

    let snapshot = backend.export_snapshot().await.unwrap();
    assert_eq!(
        snapshot["collections"]["ghost"],
        json!({ "type": "document", "documents": {}, "indexes": [{
            "index_type": "persistent", "fields": ["x"], "unique": false,
            "sparse": false, "name": "x_idx"
        }] }),
        "{mode}: export"
    );
    let fresh = NativeBackend::new();
    fresh.import_snapshot(&snapshot).await.unwrap();
    holds_the_declared_collection(&fresh, &format!("{mode}, imported")).await;

    if let Some(reopen) = reopen {
        drop(backend);
        holds_the_declared_collection(&reopen(), &format!("{mode}, reopened")).await;
    }
}

#[tokio::test]
async fn a_declared_collection_survives_export_import_and_reopen_in_every_mode() {
    check(NativeBackend::new(), None, "memory").await;
    let dir = TempDir(std::env::temp_dir().join(format!("cg-declared-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let embedded = dir.0.join("e.redb");
    let open = || NativeBackend::open(&embedded).unwrap();
    check(open(), Some(&open), "resident-embedded").await;
    let sidecar = dir.0.join("s.redb");
    let open = || {
        NativeBackend::open_with_modes(&sidecar, VectorMode::Sidecar, StorageMode::Resident, 0)
            .unwrap()
    };
    check(open(), Some(&open), "resident-sidecar").await;
    let paged = dir.0.join("p.redb");
    let open = || {
        NativeBackend::open_with_modes(&paged, VectorMode::Sidecar, StorageMode::Paged, 1024)
            .unwrap()
    };
    check(open(), Some(&open), "paged-sidecar").await;
}
