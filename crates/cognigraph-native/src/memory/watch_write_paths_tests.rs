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
