//! An update in an atomic batch merges a JSON object into the stored
//! document, as a direct update does. Any other value (a number, a string,
//! a boolean, null or an array) refuses the whole batch in every storage
//! mode: the operations beside it write nothing, the updated document keeps
//! its fields and timestamps, no collection is created, no unique-index
//! entry is left behind and no collection is stamped as written.

use std::path::PathBuf;

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionType, GraphBackend, IndexDef, IndexType,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-batch-merge-{}", Uuid::new_v4()));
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

fn unique_code() -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["code".into()],
        unique: true,
        sparse: true,
        name: None,
    }
}

async fn seed(backend: &NativeBackend) {
    backend
        .ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    backend.ensure_index("docs", &unique_code()).await.unwrap();
    backend
        .create_document("docs", json!({"_key": "a", "code": "x", "n": 1}))
        .await
        .unwrap();
}

const BAD_MERGES: [fn() -> Value; 6] = [
    || json!(42),
    || json!("text"),
    || json!(true),
    || json!(null),
    || json!([1, 2]),
    || json!([{"n": 2}]),
];

#[tokio::test]
async fn a_batch_with_a_non_object_update_writes_nothing_in_every_mode() {
    let dir = TempDir::new();
    for (mode, backend) in modes(&dir) {
        seed(&backend).await;
        let before = backend.get_document("docs", "a").await.unwrap().unwrap();
        let docs_version = backend.collection_version("docs");
        for bad in BAD_MERGES.map(|bad| bad()) {
            for update_first in [false, true] {
                let insert = BatchOp::Insert {
                    collection: "docs".into(),
                    doc: json!({"_key": "b", "code": "y"}),
                };
                let implicit = BatchOp::Insert {
                    collection: "fresh".into(),
                    doc: json!({"_key": "c"}),
                };
                let update = BatchOp::Update {
                    collection: "docs".into(),
                    key: "a".into(),
                    merge: bad.clone(),
                };
                let ops = if update_first {
                    vec![update, insert, implicit]
                } else {
                    vec![insert, implicit, update]
                };
                let result = backend.execute_batch(ops).await;
                assert!(
                    matches!(result, Err(CogniGraphError::ValidationError(_))),
                    "{mode}: a batch updating with {bad} was not refused: {result:?}"
                );
                assert_eq!(
                    backend.get_document("docs", "a").await.unwrap().unwrap(),
                    before,
                    "{mode}: {bad} changed the updated document or its timestamps"
                );
                assert!(
                    backend.get_document("docs", "b").await.unwrap().is_none(),
                    "{mode}: the insert beside {bad} was written"
                );
                assert!(
                    !backend
                        .list_collections()
                        .await
                        .unwrap()
                        .iter()
                        .any(|info| info.name == "fresh"),
                    "{mode}: the batch with {bad} created a collection"
                );
                assert_eq!(
                    backend.collection_version("docs"),
                    docs_version,
                    "{mode}: the batch with {bad} stamped the collection as written"
                );
                assert_eq!(backend.collection_version("fresh"), 0, "{mode}: {bad}");
            }
        }
        // No unique entry of the refused insert is left behind, and the
        // stored one still holds.
        backend
            .create_document("docs", json!({"_key": "d", "code": "y"}))
            .await
            .unwrap();
        assert!(
            backend
                .create_document("docs", json!({"_key": "e", "code": "x"}))
                .await
                .is_err(),
            "{mode}: the unique entry of `a` was lost"
        );
    }
}

#[tokio::test]
async fn an_object_update_in_a_batch_still_merges_in_every_mode() {
    let dir = TempDir::new();
    for (mode, backend) in modes(&dir) {
        seed(&backend).await;
        backend
            .execute_batch(vec![
                BatchOp::Update {
                    collection: "docs".into(),
                    key: "a".into(),
                    merge: json!({"n": 2}),
                },
                BatchOp::Update {
                    collection: "docs".into(),
                    key: "a".into(),
                    merge: json!({}),
                },
            ])
            .await
            .unwrap_or_else(|error| panic!("{mode}: {error}"));
        let doc = backend.get_document("docs", "a").await.unwrap().unwrap();
        assert_eq!(doc["n"], 2, "{mode}");
        assert_eq!(doc["code"], "x", "{mode}");
    }
}
