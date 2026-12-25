//! Every write path publishes the keys it commits to open update watches.
//! After any write to a watched key, `apply_updates` refuses the whole
//! update with a conflict and writes nothing, in every storage mode.
//!
//! A watched key must exist both when the watch starts and when it is
//! applied, or the update answers "not found" without consulting the watch.
//! So a create, a bulk insert, a delete and a drop can reach a watched key
//! only in a pair that removes it and writes it back unchanged. Only the
//! watch can tell that anything happened, but either half of the pair is
//! enough for the refusal: the cases show what an update relies on, not
//! that each half publishes on its own.
//!
//! The watch a CGQL mutation writes under hears of the same writes, and
//! refuses a changed document on every path it can be written by.

use std::collections::HashMap;

use cognigraph_core::{BatchOp, CogniGraphError, CollectionType, GraphBackend};
use cognigraph_query::{ExecutionBudget, QueryMode, parse_and_execute_backend_with_options};
use serde_json::{Value, json};

use super::NativeBackend;
use super::batch_merge_tests::{TempDir, modes};

#[derive(Clone, Copy, Debug)]
enum Write {
    Create,
    Update,
    Replace,
    Delete,
    BulkInsert,
    ExecuteBatch,
    ImportSnapshot,
    UpsertEdge,
    CgqlMutation,
    Drop,
}

const WRITES: [Write; 10] = [
    Write::Create,
    Write::Update,
    Write::Replace,
    Write::Delete,
    Write::BulkInsert,
    Write::ExecuteBatch,
    Write::ImportSnapshot,
    Write::UpsertEdge,
    Write::CgqlMutation,
    Write::Drop,
];

fn row() -> Value {
    json!({"_key": "a", "n": 1})
}

async fn seed(backend: &NativeBackend) -> String {
    backend
        .ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection("links", CollectionType::Edge)
        .await
        .unwrap();
    backend.create_document("docs", row()).await.unwrap();
    backend
        .upsert_edge("links", "docs/a", "docs/b", "r", json!({"w": 1}))
        .await
        .unwrap()["_key"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The collection and key the write reaches.
fn target(write: Write, edge: &str) -> (&'static str, String) {
    match write {
        Write::UpsertEdge => ("links", edge.to_string()),
        _ => ("docs", "a".to_string()),
    }
}

async fn perform(backend: &NativeBackend, write: Write) {
    let delete = || backend.delete_document("docs", "a");
    match write {
        Write::Create => {
            delete().await.unwrap();
            backend.create_document("docs", row()).await.unwrap();
        }
        Write::Update => {
            backend
                .update_document("docs", "a", json!({"n": 2}))
                .await
                .unwrap();
        }
        Write::Replace => {
            backend.replace_document("docs", "a", row()).await.unwrap();
        }
        Write::Delete => {
            assert!(delete().await.unwrap());
            backend.bulk_insert("docs", vec![row()]).unwrap();
        }
        Write::BulkInsert => {
            backend
                .execute_batch(vec![BatchOp::Delete {
                    collection: "docs".into(),
                    key: "a".into(),
                }])
                .await
                .unwrap();
            backend.bulk_insert("docs", vec![row()]).unwrap();
        }
        Write::ExecuteBatch => {
            backend
                .execute_batch(vec![BatchOp::Update {
                    collection: "docs".into(),
                    key: "a".into(),
                    merge: json!({"n": 3}),
                }])
                .await
                .unwrap();
        }
        Write::ImportSnapshot => {
            let snapshot = json!({"collections": {"docs": {
                "type": "document",
                "documents": {"a": {"_key": "a", "n": 4}}
            }}});
            backend.import_snapshot(&snapshot).await.unwrap();
        }
        Write::UpsertEdge => {
            backend
                .upsert_edge("links", "docs/a", "docs/b", "r", json!({"w": 2}))
                .await
                .unwrap();
        }
        Write::CgqlMutation => {
            parse_and_execute_backend_with_options(
                "UPDATE \"a\" WITH {n: 5} IN docs",
                backend,
                &HashMap::new(),
                QueryMode::ReadWrite,
                ExecutionBudget::default(),
            )
            .await
            .unwrap();
        }
        Write::Drop => {
            backend.drop_collection("docs").await.unwrap();
            backend
                .ensure_collection("docs", CollectionType::Document)
                .await
                .unwrap();
            backend.create_document("docs", row()).await.unwrap();
        }
    }
}

#[tokio::test]
async fn every_write_path_makes_a_watched_update_refuse() {
    for write in WRITES {
        let dir = TempDir::new();
        for (mode, backend) in modes(&dir) {
            let edge = seed(&backend).await;
            let (collection, key) = target(write, &edge);
            let watch = backend
                .watch_updates(collection, vec![key.clone()])
                .await
                .unwrap();
            perform(&backend, write).await;
            let before = backend.get_document(collection, &key).await.unwrap();
            let refused = backend
                .apply_updates(watch, vec![json!({"embedding": [1.0, 0.0]})])
                .await;
            assert!(
                matches!(refused, Err(CogniGraphError::DocumentConflict(_))),
                "{write:?} in {mode}: {refused:?}"
            );
            assert_eq!(
                backend.get_document(collection, &key).await.unwrap(),
                before,
                "{write:?} in {mode}"
            );
            // The opposite case: a watch started after the write applies.
            let fresh = backend
                .watch_updates(collection, vec![key.clone()])
                .await
                .unwrap();
            backend
                .apply_updates(fresh, vec![json!({"embedding": [0.0, 1.0]})])
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn every_write_path_is_noted_unless_the_watch_guards_it() {
    for write in WRITES {
        let dir = TempDir::new();
        for (mode, backend) in modes(&dir) {
            let edge = seed(&backend).await;
            let (collection, key) = target(write, &edge);
            let watch = backend.watch_writes(collection).await.unwrap();
            let other = backend.watch_writes("other").await.unwrap();
            watch.guard(perform(&backend, write)).await;
            assert!(!watch.changed(&key), "own {write:?} in {mode}");
            perform(&backend, write).await;
            assert!(watch.changed(&key), "{write:?} in {mode}");
            assert!(!other.changed(&key), "{write:?} in {mode}");
        }
    }
}

#[tokio::test]
async fn a_guard_refuses_a_changed_document_on_every_write_path() {
    let dir = TempDir::new();
    for (mode, backend) in modes(&dir) {
        let edge = seed(&backend).await;
        let new = |key: &str| json!({"_key": key, "n": 0});
        for key in ["gone", "same"] {
            backend.create_document("docs", new(key)).await.unwrap();
        }
        let docs = backend.watch_writes("docs").await.unwrap();
        let links = backend.watch_writes("links").await.unwrap();
        perform(&backend, Write::Update).await;
        perform(&backend, Write::UpsertEdge).await;
        backend.delete_document("docs", "gone").await.unwrap();
        let state = backend.export_snapshot().await.unwrap();

        let (c, k) = ("docs".to_string(), "a".to_string());
        let merge = json!({"n": 9});
        let batch = |op| backend.execute_batch(vec![op]);
        let update = BatchOp::Update {
            collection: c.clone(),
            key: k.clone(),
            merge: merge.clone(),
        };
        let delete = BatchOp::Delete {
            collection: c,
            key: k,
        };
        let bulk = async { backend.bulk_insert("docs", vec![new("new"), new("gone")]) };
        let edges = backend.upsert_edge("links", "docs/a", "docs/b", "r", merge.clone());
        for (path, refused) in [
            (
                "update",
                docs.guard(backend.update_document("docs", "a", merge.clone()))
                    .await
                    .err(),
            ),
            (
                "replace",
                docs.guard(backend.replace_document("docs", "a", row()))
                    .await
                    .err(),
            ),
            (
                "delete",
                docs.guard(backend.delete_document("docs", "a")).await.err(),
            ),
            (
                "create",
                docs.guard(backend.create_document("docs", new("gone")))
                    .await
                    .err(),
            ),
            ("bulk insert", docs.guard(bulk).await.err()),
            ("batch update", docs.guard(batch(update)).await.err()),
            ("batch delete", docs.guard(batch(delete)).await.err()),
            ("edge", links.guard(edges).await.err()),
        ] {
            assert!(
                matches!(refused, Some(CogniGraphError::DocumentConflict(_))),
                "{path} in {mode}: {refused:?}"
            );
        }
        assert_eq!(backend.export_snapshot().await.unwrap(), state, "{mode}");
        assert!(links.changed(&edge));

        // The document next to it, and any without the guard, can be written.
        docs.guard(backend.update_document("docs", "same", merge.clone()))
            .await
            .unwrap();
        backend.update_document("docs", "a", merge).await.unwrap();
    }
}
