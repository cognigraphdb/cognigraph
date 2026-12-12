//! A document key or collection name holding the NUL character, which a
//! persistent store uses to separate a collection from a key, is refused
//! in every storage mode, the in-memory one included, so an export of any
//! store imports into a persistent one. A refused write leaves no row and no
//! catalog entry; keys and values that persistent stores accept still
//! round-trip through an export.

use std::path::PathBuf;

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionType, GraphBackend, IndexDef, IndexType,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

const NUL_KEY: &str = "a\u{0}b";

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-key-portability-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn modes(dir: &TempDir) -> Vec<(&'static str, NativeBackend)> {
    vec![
        ("in-memory", NativeBackend::new()),
        (
            "resident",
            NativeBackend::open(dir.0.join("resident.redb")).unwrap(),
        ),
        (
            "resident sidecar",
            NativeBackend::open_with_mode(dir.0.join("sidecar.redb"), VectorMode::Sidecar).unwrap(),
        ),
        (
            "paged",
            NativeBackend::open_with_modes(
                dir.0.join("paged.redb"),
                VectorMode::Sidecar,
                StorageMode::Paged,
                1 << 20,
            )
            .unwrap(),
        ),
    ]
}

fn refused<T: std::fmt::Debug>(mode: &str, what: &str, result: cognigraph_core::Result<T>) {
    assert!(
        matches!(result, Err(CogniGraphError::ValidationError(_))),
        "{mode}: {what} was not refused as invalid: {result:?}"
    );
}

async fn names(backend: &NativeBackend) -> Vec<String> {
    let mut names: Vec<String> = backend
        .list_collections()
        .await
        .unwrap()
        .into_iter()
        .map(|info| info.name)
        .collect();
    names.sort();
    names
}

async fn keys(backend: &NativeBackend, collection: &str) -> Vec<String> {
    let mut keys: Vec<String> = backend
        .list_documents(collection, None, None)
        .await
        .unwrap()
        .iter()
        .map(|doc| doc["_key"].as_str().unwrap().to_string())
        .collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn every_write_path_refuses_a_nul_in_a_key_or_collection_name_in_every_mode() {
    let dir = TempDir::new();
    for (mode, backend) in modes(&dir) {
        // Implicit creation by the first write: no row, no collection.
        refused(
            mode,
            "create into a new collection",
            backend
                .create_document("fresh", json!({"_key": NUL_KEY}))
                .await,
        );
        refused(
            mode,
            "create edge into a new collection",
            backend
                .create_edge(
                    "fresh_links",
                    json!({"_key": NUL_KEY, "_from": "docs/a", "_to": "docs/b"}),
                )
                .await,
        );
        refused(
            mode,
            "batch insert into a new collection",
            backend
                .execute_batch(vec![
                    BatchOp::Insert {
                        collection: "fresh_batch".into(),
                        doc: json!({"_key": "ok"}),
                    },
                    BatchOp::Insert {
                        collection: "fresh_batch".into(),
                        doc: json!({"_key": NUL_KEY}),
                    },
                ])
                .await,
        );
        refused(
            mode,
            "batch upsert",
            backend
                .execute_batch(vec![BatchOp::Upsert {
                    collection: "fresh_upsert".into(),
                    doc: json!({"_key": NUL_KEY}),
                }])
                .await,
        );
        refused(
            mode,
            "import",
            backend
                .import_snapshot(&json!({"collections": {
                    "fresh_import": {"type": "document", "documents": {"ok": {}, NUL_KEY: {}}},
                }}))
                .await,
        );
        assert!(
            names(&backend).await.is_empty(),
            "{mode}: {:?}",
            names(&backend).await
        );

        // Collection names, created explicitly or by a write.
        let name = "bad\u{0}name";
        refused(
            mode,
            "explicit collection",
            backend
                .ensure_collection(name, CollectionType::Document)
                .await,
        );
        refused(
            mode,
            "implicit collection",
            backend.create_document(name, json!({"_key": "k"})).await,
        );
        refused(
            mode,
            "import collection",
            backend
                .import_snapshot(&json!({"collections": {name: {"documents": {"k": {}}}}}))
                .await,
        );
        assert!(
            names(&backend).await.is_empty(),
            "{mode}: {:?}",
            names(&backend).await
        );

        // Existing collections: the refused key leaves no row.
        backend
            .ensure_collection("docs", CollectionType::Document)
            .await
            .unwrap();
        backend
            .create_document("docs", json!({"_key": "a"}))
            .await
            .unwrap();
        refused(
            mode,
            "create",
            backend
                .create_document("docs", json!({"_key": NUL_KEY}))
                .await,
        );
        refused(
            mode,
            "bulk insert",
            backend.bulk_insert("docs", vec![json!({"_key": NUL_KEY})]),
        );
        refused(
            mode,
            "batch insert beside an update",
            backend
                .execute_batch(vec![
                    BatchOp::Update {
                        collection: "docs".into(),
                        key: "a".into(),
                        merge: json!({"n": 1}),
                    },
                    BatchOp::Insert {
                        collection: "docs".into(),
                        doc: json!({"_key": NUL_KEY}),
                    },
                ])
                .await,
        );
        assert_eq!(keys(&backend, "docs").await, ["a"], "{mode}");
        assert!(
            backend.get_document("docs", "a").await.unwrap().unwrap()["n"].is_null(),
            "{mode}: the update beside the refused insert was applied"
        );
        assert_eq!(names(&backend).await, ["docs"], "{mode}");
    }
}

#[tokio::test]
async fn an_export_of_every_mode_imports_into_a_persistent_store() {
    let dir = TempDir::new();
    for (mode, backend) in modes(&dir) {
        backend
            .ensure_collection("docs", CollectionType::Document)
            .await
            .unwrap();
        backend
            .ensure_index(
                "docs",
                &IndexDef {
                    index_type: IndexType::Persistent,
                    fields: vec!["code".into()],
                    unique: true,
                    sparse: true,
                    name: None,
                },
            )
            .await
            .unwrap();
        // Keys persistent stores accept, and a unique value holding a NUL
        // (values are not separated by it).
        for (key, code) in [("a b", "x\u{0}y"), ("ünï-cødé", "z"), ("k:1.2@3", "w")] {
            backend
                .create_document("docs", json!({"_key": key, "code": code}))
                .await
                .unwrap_or_else(|error| panic!("{mode}: {key:?}: {error}"));
        }
        let snapshot: Value = backend.export_snapshot().await.unwrap();
        let target_dir = TempDir::new();
        let target = NativeBackend::open(target_dir.0.join("target.redb")).unwrap();
        target
            .import_snapshot(&snapshot)
            .await
            .unwrap_or_else(|error| panic!("{mode}: the export did not import: {error}"));
        assert_eq!(
            keys(&target, "docs").await,
            keys(&backend, "docs").await,
            "{mode}"
        );
        assert!(
            target
                .create_document("docs", json!({"code": "x\u{0}y"}))
                .await
                .is_err(),
            "{mode}: the unique value did not carry over"
        );
    }
}
