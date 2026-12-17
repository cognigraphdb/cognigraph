//! A snapshot collection entry is an object whose optional members, when
//! present, have the shape an export writes: `type` is "document" or
//! "edge", `indexes` an array and `documents` a key-to-document map. An
//! entry that supplies any of them in another shape refuses the whole
//! import before anything is written, in every storage mode and after a
//! reopen; leaving one out keeps its default.

use std::path::PathBuf;

use cognigraph_core::{CogniGraphError, GraphBackend};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-snapshot-entry-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Opens a store; called again, reopens it (a new one for the in-memory mode).
type Open = Box<dyn Fn() -> NativeBackend>;

/// Each mode, with the way to open it.
fn modes(dir: &TempDir) -> Vec<(&'static str, Open)> {
    let resident = dir.0.join("resident.redb");
    let sidecar = dir.0.join("sidecar.redb");
    let paged = dir.0.join("paged.redb");
    vec![
        ("in-memory", Box::new(NativeBackend::new)),
        (
            "resident",
            Box::new(move || NativeBackend::open(&resident).unwrap()),
        ),
        (
            "resident sidecar",
            Box::new(move || NativeBackend::open_with_mode(&sidecar, VectorMode::Sidecar).unwrap()),
        ),
        (
            "paged",
            Box::new(move || {
                NativeBackend::open_with_modes(
                    &paged,
                    VectorMode::Sidecar,
                    StorageMode::Paged,
                    1 << 20,
                )
                .unwrap()
            }),
        ),
    ]
}

fn malformed_entries() -> Vec<(&'static str, Value)> {
    let doc = json!({"a": {"v": 1}});
    vec![
        (
            "documents as an array",
            json!({"type": "document", "documents": [{"_key": "a", "v": 1}]}),
        ),
        (
            "documents as a string",
            json!({"type": "document", "documents": "a"}),
        ),
        (
            "documents null",
            json!({"type": "document", "documents": null}),
        ),
        (
            "indexes as an object",
            json!({"type": "document", "indexes": {"index_type": "persistent", "fields": ["v"], "unique": true}, "documents": doc}),
        ),
        (
            "indexes null",
            json!({"type": "document", "indexes": null, "documents": doc}),
        ),
        (
            "an unknown type",
            json!({"type": "graph", "documents": doc}),
        ),
        (
            "a type that is not a string",
            json!({"type": 1, "documents": doc}),
        ),
        ("type null", json!({"type": null, "documents": doc})),
        ("an entry that is a number", json!(7)),
        ("an entry that is an array", json!([{"v": 1}])),
        ("an entry that is null", Value::Null),
    ]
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

#[tokio::test]
async fn a_malformed_entry_beside_a_valid_one_refuses_the_whole_import() {
    let dir = TempDir::new();
    for (mode, open) in modes(&dir) {
        let backend = open();
        for (what, entry) in malformed_entries() {
            let snapshot = json!({"collections": {
                "good": {"type": "document", "documents": {"g": {"v": 1}},
                         "indexes": [{"index_type": "persistent", "fields": ["v"], "unique": true}]},
                "bad": entry,
            }});
            let result = backend.import_snapshot(&snapshot).await;
            assert!(
                matches!(result, Err(CogniGraphError::ValidationError(_))),
                "{mode}: a snapshot with {what} was not refused: {result:?}"
            );
            assert!(
                names(&backend).await.is_empty(),
                "{mode}: the import with {what} published {:?}",
                names(&backend).await
            );
        }
        drop(backend);
        if mode != "in-memory" {
            let reopened = open();
            assert!(
                names(&reopened).await.is_empty(),
                "{mode}: a refused import survived the reopen: {:?}",
                names(&reopened).await
            );
        }
    }
}

#[tokio::test]
async fn an_entry_that_leaves_optional_members_out_still_imports() {
    let dir = TempDir::new();
    for (mode, open) in modes(&dir) {
        let backend = open();
        backend
            .import_snapshot(&json!({"collections": {
                "untyped": {"documents": {"a": {"v": 1}}},
                "unindexed": {"type": "document", "documents": {"b": {"v": 2}}},
                "empty": {"type": "edge"},
                "bare": {},
            }}))
            .await
            .unwrap_or_else(|error| panic!("{mode}: {error}"));
        assert_eq!(
            names(&backend).await,
            ["bare", "empty", "unindexed", "untyped"],
            "{mode}"
        );
        assert_eq!(
            backend.get_document("untyped", "a").await.unwrap().unwrap()["v"],
            1,
            "{mode}"
        );
        let edges = backend
            .list_collections()
            .await
            .unwrap()
            .into_iter()
            .find(|info| info.name == "empty")
            .unwrap();
        assert_eq!(edges.collection_type.as_str(), "edge", "{mode}");
    }
}

#[tokio::test]
async fn an_exported_snapshot_round_trips_in_every_mode() {
    let dir = TempDir::new();
    for (mode, open) in modes(&dir) {
        let source = open();
        source
            .import_snapshot(&json!({"collections": {
                "people": {"type": "document",
                           "indexes": [{"index_type": "persistent", "fields": ["email"], "unique": true}],
                           "documents": {"p1": {"email": "a@example.test"}, "p2": {"email": "b@example.test"}}},
                "knows": {"type": "edge", "documents": {"k": {"_from": "people/p1", "_to": "people/p2"}}},
            }}))
            .await
            .unwrap_or_else(|error| panic!("{mode}: {error}"));
        let exported = source.export_snapshot().await.unwrap();
        let target = NativeBackend::new();
        target
            .import_snapshot(&exported)
            .await
            .unwrap_or_else(|error| panic!("{mode}: the export did not import: {error}"));
        assert_eq!(names(&target).await, ["knows", "people"], "{mode}");
        assert!(
            target
                .create_document("people", json!({"email": "a@example.test"}))
                .await
                .is_err(),
            "{mode}: the unique index did not round-trip"
        );
    }
}
