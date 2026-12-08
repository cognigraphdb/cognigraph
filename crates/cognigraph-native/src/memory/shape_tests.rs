//! One document shape on every write path, in every storage mode: a stored
//! document is a JSON object, a given `_key` is a non-empty string, and an
//! edge has string `_from` and `_to`. A refused write changes nothing.
//! Predicates and projections see the document a read returns, so a
//! predicate on `embedding` selects the same rows in every mode.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionType, Direction, FieldPredicate, GraphBackend, PredicateOp,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-shape-{}", Uuid::new_v4()));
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

async fn seed(backend: &NativeBackend) -> String {
    backend
        .ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    backend
        .create_document("docs", json!({"_key": "a", "n": 1}))
        .await
        .unwrap();
    let edge = backend
        .upsert_edge("links", "docs/a", "docs/b", "knows", json!({}))
        .await
        .unwrap();
    edge["_key"].as_str().unwrap().to_string()
}

async fn keys(backend: &NativeBackend, collection: &str) -> Vec<String> {
    let mut keys: Vec<String> = backend
        .list_documents(collection, None, None)
        .await
        .unwrap()
        .iter()
        .map(|doc| doc["_key"].as_str().unwrap_or("<none>").to_string())
        .collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn every_write_path_refuses_a_malformed_document_in_every_mode() {
    let dir = TempDir::new();
    for (mode, backend) in modes(&dir) {
        let edge = seed(&backend).await;
        let edge_doc = backend.get_document("links", &edge).await.unwrap().unwrap();

        for bad in [json!(42), json!([1, 2]), json!("text"), json!(null)] {
            refused(
                mode,
                &format!("create {bad}"),
                backend.create_document("docs", bad.clone()).await,
            );
            refused(
                mode,
                &format!("create edge {bad}"),
                backend.create_edge("links", bad.clone()).await,
            );
            refused(
                mode,
                &format!("update with {bad}"),
                backend.update_document("docs", "a", bad.clone()).await,
            );
            refused(
                mode,
                &format!("replace with {bad}"),
                backend.replace_document("docs", "a", bad.clone()).await,
            );
            refused(
                mode,
                &format!("upsert edge data {bad}"),
                backend
                    .upsert_edge("links", "docs/a", "docs/c", "knows", bad.clone())
                    .await,
            );
            refused(
                mode,
                &format!("batch insert {bad}"),
                backend
                    .execute_batch(vec![BatchOp::Insert {
                        collection: "docs".into(),
                        doc: bad.clone(),
                    }])
                    .await,
            );
            refused(
                mode,
                &format!("batch upsert {bad}"),
                backend
                    .execute_batch(vec![BatchOp::Upsert {
                        collection: "docs".into(),
                        doc: bad.clone(),
                    }])
                    .await,
            );
            refused(
                mode,
                &format!("bulk insert {bad}"),
                backend.bulk_insert("docs", vec![bad.clone()]),
            );
        }
        for key in [json!(""), json!(5), json!(null), json!({"k": 1})] {
            let doc = json!({"_key": key, "n": 2});
            refused(
                mode,
                &format!("create _key {key}"),
                backend.create_document("docs", doc.clone()).await,
            );
            refused(
                mode,
                &format!("batch insert _key {key}"),
                backend
                    .execute_batch(vec![BatchOp::Insert {
                        collection: "docs".into(),
                        doc: doc.clone(),
                    }])
                    .await,
            );
            let edge = json!({"_key": key, "_from": "docs/a", "_to": "docs/b"});
            refused(
                mode,
                &format!("create edge _key {key}"),
                backend.create_edge("links", edge).await,
            );
        }
        // An edge keeps its endpoints through every rewrite.
        refused(
            mode,
            "replace an edge without endpoints",
            backend
                .replace_document("links", &edge, json!({"x": 1}))
                .await,
        );
        refused(
            mode,
            "update an edge's _from to a number",
            backend
                .update_document("links", &edge, json!({"_from": 5}))
                .await,
        );
        refused(
            mode,
            "update an edge's _to to null",
            backend
                .update_document("links", &edge, json!({"_to": null}))
                .await,
        );
        refused(
            mode,
            "batch replace an edge without endpoints",
            backend
                .execute_batch(vec![BatchOp::Replace {
                    collection: "links".into(),
                    key: edge.clone(),
                    doc: json!({"x": 1}),
                }])
                .await,
        );
        refused(
            mode,
            "batch update an edge's _to to null",
            backend
                .execute_batch(vec![BatchOp::Update {
                    collection: "links".into(),
                    key: edge.clone(),
                    merge: json!({"_to": null}),
                }])
                .await,
        );

        assert_eq!(keys(&backend, "docs").await, vec!["a"], "{mode}");
        assert_eq!(
            backend.get_document("docs", "a").await.unwrap().unwrap()["n"],
            json!(1),
            "{mode}"
        );
        assert_eq!(keys(&backend, "links").await, vec![edge.clone()], "{mode}");
        assert_eq!(
            backend.get_document("links", &edge).await.unwrap().unwrap(),
            edge_doc,
            "{mode}"
        );
        let found = backend
            .get_edges("links", "docs/a", Direction::Outbound)
            .await
            .unwrap();
        assert_eq!(found.len(), 1, "{mode}: the edge is still adjacent");
        // A refused upsert recorded nothing: a valid one inserts once.
        backend
            .upsert_edge("links", "docs/a", "docs/c", "knows", json!({"w": 1}))
            .await
            .unwrap();
        backend
            .upsert_edge("links", "docs/a", "docs/c", "knows", json!({"w": 2}))
            .await
            .unwrap();
        assert_eq!(keys(&backend, "links").await.len(), 2, "{mode}");
    }
}

#[tokio::test]
async fn a_snapshot_import_refuses_a_malformed_document() {
    let dir = TempDir::new();
    for (mode, backend) in modes(&dir) {
        for (collection, doc) in [
            (json!({"type": "document"}), json!(42)),
            (json!({"type": "edge"}), json!({"_from": "docs/a"})),
        ] {
            let mut entry = collection;
            entry["documents"] = json!({ "k": doc });
            let snapshot = json!({"collections": {"imported": entry}});
            refused(
                mode,
                &format!("import {doc}"),
                backend.import_json(&snapshot).await,
            );
        }
    }
}

#[tokio::test]
async fn a_failed_commit_in_an_edge_upsert_leaves_no_collection_behind() {
    let dir = TempDir::new();
    for (mode, backend) in modes(&dir).into_iter().skip(1) {
        backend.fail_next_commit.store(true, Ordering::SeqCst);
        let failed = backend
            .upsert_edge("fresh", "docs/a", "docs/b", "knows", json!({}))
            .await;
        assert!(failed.is_err(), "{mode}");
        let names: Vec<String> = backend
            .list_collections()
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert!(!names.contains(&"fresh".to_string()), "{mode}: {names:?}");
        backend
            .ensure_collection("fresh", CollectionType::Document)
            .await
            .unwrap();
    }
}

fn eq(path: &str, value: Value) -> FieldPredicate {
    FieldPredicate {
        path: vec![path.to_string()],
        op: PredicateOp::Eq,
        value,
    }
}

#[tokio::test]
async fn a_predicate_or_projection_on_embedding_answers_the_same_in_every_sidecar_mode() {
    let dir = TempDir::new();
    let mut answers = Vec::new();
    for (mode, backend) in modes(&dir).into_iter().skip(2) {
        backend
            .ensure_collection("vecs", CollectionType::Document)
            .await
            .unwrap();
        backend
            .bulk_insert(
                "vecs",
                vec![
                    json!({"_key": "with", "embedding": [1.0, 0.0], "tag": "t"}),
                    json!({"_key": "without", "tag": "t"}),
                ],
            )
            .unwrap();
        let scan = backend
            .list_documents_filtered("vecs", &[eq("embedding", Value::Null)], None, None, None)
            .await
            .unwrap();
        let candidates = backend
            .list_documents_filtered(
                "vecs",
                &[eq("_key", json!("with")), eq("embedding", Value::Null)],
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let fields = vec!["embedding".to_string(), "_key".to_string()];
        let projected = backend
            .list_documents_projected("vecs", &fields, None, None)
            .await
            .unwrap();
        let after_key = backend
            .list_documents_after_key("vecs", None, &fields, 10)
            .await
            .unwrap();
        let keys = |rows: &[Value]| -> Vec<String> {
            let mut keys: Vec<String> = rows.iter().map(|r| r["_key"].to_string()).collect();
            keys.sort();
            keys
        };
        answers.push((
            mode,
            keys(&scan),
            keys(&candidates),
            projected
                .iter()
                .filter(|r| !r["embedding"].is_null())
                .count(),
            after_key
                .iter()
                .filter(|r| !r["embedding"].is_null())
                .count(),
        ));
    }
    let (_, scan, candidates, projected, after_key) = &answers[0];
    // Sidecar documents are read without their vector, so `embedding` is
    // null on every row.
    assert_eq!(scan, &vec!["\"with\"", "\"without\""]);
    assert_eq!(candidates, &vec!["\"with\""]);
    assert_eq!((*projected, *after_key), (0, 0));
    for answer in &answers[1..] {
        assert_eq!(
            (&answers[0].1, &answers[0].2, answers[0].3, answers[0].4),
            (&answer.1, &answer.2, answer.3, answer.4),
            "{} differs from {}",
            answer.0,
            answers[0].0
        );
    }
}
