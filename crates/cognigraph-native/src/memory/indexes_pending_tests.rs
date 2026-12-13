//! A declaration whose collection does not exist, as a store written before
//! a declaration created its collection can still hold, answers no read:
//! the indexed and the unindexed filter both report the missing collection.
//! Once the collection is created the declaration answers as usual.

use cognigraph_core::{
    CogniGraphError, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
};
use serde_json::json;

use crate::NativeBackend;

fn eq(field: &str, value: serde_json::Value) -> Vec<FieldPredicate> {
    vec![FieldPredicate {
        path: vec![field.to_string()],
        op: PredicateOp::Eq,
        value,
    }]
}

#[tokio::test]
async fn a_declaration_without_its_collection_answers_no_read() {
    let backend = NativeBackend::new();
    backend
        .write_state()
        .unwrap()
        .indexes
        .entry("ghost".to_string())
        .or_default()
        .push(IndexDef {
            index_type: IndexType::Persistent,
            fields: vec!["x".into()],
            unique: false,
            sparse: false,
            name: Some("x_idx".into()),
        });
    for (path, predicates) in [
        ("indexed", eq("x", json!(1))),
        ("unindexed", eq("y", json!(1))),
        ("primary key", eq("_key", json!("a"))),
    ] {
        let read = backend
            .list_documents_filtered("ghost", &predicates, None, Some(0), None)
            .await;
        assert!(
            matches!(read, Err(CogniGraphError::CollectionNotFound(_))),
            "the {path} read gave {read:?}"
        );
    }
    assert_eq!(backend.list_indexes("ghost").await.unwrap().len(), 1);

    backend
        .create_document("ghost", json!({ "_key": "a", "x": 1 }))
        .await
        .unwrap();
    let rows = backend
        .list_documents_filtered("ghost", &eq("x", json!(1)), None, None, None)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
}
