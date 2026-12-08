//! A collection is created only under a name it can be addressed by: not
//! empty and without `/`, which separates a document id's collection from
//! its key. Every write path that creates a collection refuses such a name,
//! in every storage mode, and leaves nothing behind.

use std::path::PathBuf;

use cognigraph_core::{BatchOp, CogniGraphError, CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("cognigraph-names-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Memory,
    Resident,
    Paged,
}

fn open(mode: Mode, dir: &TempDir) -> NativeBackend {
    let path = dir.0.join("data.redb");
    match mode {
        Mode::Memory => NativeBackend::new(),
        Mode::Resident => NativeBackend::open(path).unwrap(),
        Mode::Paged => NativeBackend::open_with_modes(
            path,
            VectorMode::Sidecar,
            StorageMode::Paged,
            8 * 1024 * 1024,
        )
        .unwrap(),
    }
}

fn refused(result: Result<impl std::fmt::Debug, CogniGraphError>, context: &str) {
    match result {
        Err(CogniGraphError::ValidationError(message)) => assert!(
            message.contains("collection names must be non-empty"),
            "{context}: {message}"
        ),
        other => panic!("{context}: expected a validation error, got {other:?}"),
    }
}

const BAD: [&str; 3] = ["", "a/b", "/"];

#[tokio::test]
async fn every_path_that_creates_a_collection_refuses_an_unaddressable_name() {
    for mode in [Mode::Memory, Mode::Resident, Mode::Paged] {
        let dir = TempDir::new();
        let backend = open(mode, &dir);
        backend
            .create_document("docs", json!({"_key": "a"}))
            .await
            .unwrap();
        backend
            .create_document("docs", json!({"_key": "b"}))
            .await
            .unwrap();
        for name in BAD {
            let context = format!("{mode:?} {name:?}");
            refused(
                backend.create_document(name, json!({"x": 1})).await,
                &format!("{context} create"),
            );
            refused(
                backend
                    .execute_batch(vec![
                        BatchOp::Insert {
                            collection: "docs".into(),
                            doc: json!({"_key": "batch-ok"}),
                        },
                        BatchOp::Insert {
                            collection: name.into(),
                            doc: json!({"_key": "k"}),
                        },
                    ])
                    .await,
                &format!("{context} batch"),
            );
            assert!(
                backend
                    .get_document("docs", "batch-ok")
                    .await
                    .unwrap()
                    .is_none(),
                "{context}: a refused batch writes nothing"
            );
            // Bulk insert never creates a collection.
            assert!(
                backend
                    .bulk_insert(name, vec![json!({"_key": "k"})])
                    .is_err(),
                "{context} bulk"
            );
            refused(
                backend
                    .create_edge(name, json!({"_from": "docs/a", "_to": "docs/b"}))
                    .await,
                &format!("{context} edge"),
            );
            refused(
                backend
                    .upsert_edge(name, "docs/a", "docs/b", "knows", json!({}))
                    .await,
                &format!("{context} upsert edge"),
            );
            refused(
                backend
                    .ensure_collection(name, CollectionType::Document)
                    .await,
                &format!("{context} ensure"),
            );
            let snapshot = json!({"collections": {name: {
                "type": "document",
                "documents": {"k": {"_key": "k"}}
            }}});
            refused(
                backend.import_snapshot(&snapshot).await,
                &format!("{context} import"),
            );
            let names: Vec<String> = backend
                .list_collections()
                .await
                .unwrap()
                .into_iter()
                .map(|info| info.name)
                .collect();
            assert!(
                !names.iter().any(|listed| listed == name),
                "{context}: no collection left behind: {names:?}"
            );
        }
        // Addressable names, including ones that look unusual, still work.
        for name in ["with space", "dotted.name", "ünïcode"] {
            backend
                .create_document(name, json!({"x": 1}))
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn a_persistent_store_reopens_without_the_refused_collections() {
    let dir = TempDir::new();
    {
        let backend = open(Mode::Resident, &dir);
        let _ = backend.create_document("a/b", json!({"_key": "k"})).await;
        backend
            .create_document("kept", json!({"_key": "k"}))
            .await
            .unwrap();
    }
    let backend = open(Mode::Resident, &dir);
    let names: Vec<String> = backend
        .list_collections()
        .await
        .unwrap()
        .into_iter()
        .map(|info| info.name)
        .collect();
    assert_eq!(names, vec!["kept".to_string()]);
}
