//! Declaring an index on a collection that does not exist creates it as an
//! empty document collection, unique or not. From then on the catalog, the
//! index listing and every read agree that it exists; after a drop they
//! agree that it does not, and the declaration is gone with it.

use serde_json::{Value, json};

use crate::error::CogniGraphError;
use crate::traits::GraphBackend;
use crate::types::{CollectionType, FieldPredicate, IndexDef, IndexType, PredicateOp};

fn eq(field: &str, value: Value) -> Vec<FieldPredicate> {
    vec![FieldPredicate {
        path: vec![field.to_string()],
        op: PredicateOp::Eq,
        value,
    }]
}

fn index(field: &str, unique: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec![field.to_string()],
        unique,
        sparse: false,
        name: None,
    }
}

fn keys_of(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .map(|row| row["_key"].as_str().unwrap().to_string())
        .collect()
}

/// The catalog entry of `col` as (type, count), when the backend lists collections.
async fn catalog(backend: &dyn GraphBackend, col: &str) -> Option<Option<(String, u64)>> {
    let listed = backend.list_collections().await.ok()?;
    Some(
        listed
            .into_iter()
            .find(|info| info.name == col)
            .map(|info| (info.collection_type, info.count)),
    )
}

/// The indexed and the unindexed filter, and the plain listing, of `col`.
async fn reads(backend: &dyn GraphBackend, col: &str) -> [Result<Vec<String>, CogniGraphError>; 3] {
    let filtered = |predicates: Vec<FieldPredicate>| async move {
        backend
            .list_documents_filtered(col, &predicates, None, None, None)
            .await
            .map(|rows| keys_of(&rows))
    };
    [
        filtered(eq("x", json!(1))).await,
        filtered(eq("y", json!(1))).await,
        backend
            .list_documents(col, None, None)
            .await
            .map(|rows| keys_of(&rows)),
    ]
}

fn assert_missing(results: [Result<Vec<String>, CogniGraphError>; 3], what: &str) {
    for (path, result) in ["indexed", "unindexed", "listing"].iter().zip(results) {
        assert!(
            matches!(result, Err(CogniGraphError::CollectionNotFound(_))),
            "{what}: the {path} read gave {result:?}"
        );
    }
}

fn assert_rows(results: [Result<Vec<String>, CogniGraphError>; 3], expected: &[&str], what: &str) {
    for (path, result) in ["indexed", "unindexed", "listing"].iter().zip(results) {
        assert_eq!(
            result.unwrap_or_else(|e| panic!("{what}: the {path} read failed: {e:?}")),
            expected,
            "{what}: the {path} read"
        );
    }
}

pub async fn index_declaration_contract(backend: &dyn GraphBackend, prefix: &str) {
    for unique in [false, true] {
        let col = format!("{prefix}_declared_{}", if unique { "u" } else { "n" });
        let what = if unique { "unique" } else { "non-unique" };
        backend.drop_collection(&col).await.ok();
        assert_missing(reads(backend, &col).await, &format!("{what}, before"));

        backend
            .ensure_index(&col, &index("x", unique))
            .await
            .unwrap();
        if let Some(entry) = catalog(backend, &col).await {
            assert_eq!(entry, Some(("document".to_string(), 0)), "{what}: catalog");
        }
        let names: Vec<Option<String>> = backend
            .list_indexes(&col)
            .await
            .unwrap()
            .into_iter()
            .map(|def| def.name)
            .collect();
        assert_eq!(names.len(), 1, "{what}: listing {names:?}");
        assert_rows(
            reads(backend, &col).await,
            &[],
            &format!("{what}, declared"),
        );
        // It was created as a document collection, and keeps that type.
        backend
            .ensure_collection(&col, CollectionType::Edge)
            .await
            .unwrap();
        if let Some(entry) = catalog(backend, &col).await {
            assert_eq!(
                entry,
                Some(("document".to_string(), 0)),
                "{what}: type after an edge ensure"
            );
        }

        backend
            .create_document(&col, json!({ "_key": "a", "x": 1, "y": 1 }))
            .await
            .unwrap();
        backend
            .create_document(&col, json!({ "_key": "b", "x": 2, "y": 2 }))
            .await
            .unwrap();
        assert_eq!(
            reads(backend, &col).await.map(|r| r.unwrap()),
            [vec!["a"], vec!["a"], vec!["a", "b"]],
            "{what}: after writes"
        );

        backend.drop_collection(&col).await.unwrap();
        assert!(
            backend.list_indexes(&col).await.unwrap().is_empty(),
            "{what}: a drop removes the declaration"
        );
        if let Some(entry) = catalog(backend, &col).await {
            assert_eq!(entry, None, "{what}: catalog after the drop");
        }
        assert_missing(reads(backend, &col).await, &format!("{what}, dropped"));
    }

    // On an edge collection that exists, a declaration keeps its type.
    let rels = format!("{prefix}_declared_edges");
    backend.drop_collection(&rels).await.ok();
    backend
        .ensure_collection(&rels, CollectionType::Edge)
        .await
        .unwrap();
    backend
        .ensure_index(&rels, &index("x", false))
        .await
        .unwrap();
    if let Some(entry) = catalog(backend, &rels).await {
        assert_eq!(entry, Some(("edge".to_string(), 0)), "edge catalog");
    }
    backend.drop_collection(&rels).await.unwrap();
}
