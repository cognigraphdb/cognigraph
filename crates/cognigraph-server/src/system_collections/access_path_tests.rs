//! What the guard says of how a filter is read: the truth for an ordinary
//! collection, and nothing for a hidden one, not even how large it is.

use std::sync::Arc;

use cognigraph_core::{
    ComparedField, FieldPredicate, GraphBackend, IndexLookup, OrderedIndex, PredicateOp, SortOrder,
};
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::GuardedBackend;

fn by_key(value: &str) -> [FieldPredicate; 1] {
    [FieldPredicate {
        path: vec!["_key".into()],
        op: PredicateOp::In,
        value: json!([value]),
    }]
}

#[tokio::test]
async fn a_hidden_collection_has_no_index_and_no_size() {
    let raw = NativeBackend::new();
    for collection in ["_users", "notes"] {
        raw.create_document(collection, json!({"_key": "a"}))
            .await
            .unwrap();
        assert_eq!(raw.document_count(collection).await.unwrap(), Some(1));
        assert!(
            raw.filter_index(collection, &by_key("a"))
                .await
                .unwrap()
                .is_some()
        );
    }
    let guarded = GuardedBackend::new(Arc::new(raw));
    assert_eq!(guarded.document_count("notes").await.unwrap(), Some(1));
    assert_eq!(
        guarded.filter_index("notes", &by_key("a")).await.unwrap(),
        Some(IndexLookup {
            index: "primary".into(),
            field: "_key".into()
        })
    );
    assert_eq!(guarded.document_count("_users").await.unwrap(), None);
    assert_eq!(
        guarded.filter_index("_users", &by_key("a")).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn a_hidden_collection_is_not_read_in_order_either() {
    let raw = NativeBackend::new();
    for collection in ["_users", "notes"] {
        for key in ["a", "b"] {
            raw.create_document(collection, json!({"_key": key}))
                .await
                .unwrap();
        }
    }
    let last = SortOrder {
        paths: vec![vec!["_key".into()]],
        descending: true,
    };
    let range = [ComparedField {
        path: vec!["_key".into()],
        op: PredicateOp::Ge,
    }];
    let by = IndexLookup {
        index: "primary".into(),
        field: "_key".into(),
    };
    let guarded = GuardedBackend::new(Arc::new(raw));
    let found = guarded
        .list_documents_sorted("notes", &[], &last, None, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.documents.len(), 1);
    assert_eq!(found.documents[0]["_key"], "b");
    assert_eq!(found.by, by);
    let hidden = guarded
        .list_documents_sorted("_users", &[], &last, None, 1)
        .await;
    assert!(hidden.is_err(), "{hidden:?}");
    for (collection, expected) in [
        ("notes", Some(OrderedIndex { by, answers: 1 })),
        ("_users", None),
    ] {
        let told = guarded.ordered_index(collection, &range, Some(&last)).await;
        assert_eq!(told.unwrap(), expected, "{collection}");
    }
}

/// A document that names a hidden one is refused, however it is read.
#[tokio::test]
async fn a_row_read_in_order_names_no_hidden_document() {
    let raw = NativeBackend::new();
    let edge = json!({"_key": "e", "_from": "_users/a", "_to": "notes/b"});
    raw.create_edge("links", edge).await.unwrap();
    let guarded = GuardedBackend::new(Arc::new(raw));
    let sort = SortOrder {
        paths: vec![vec!["_key".into()]],
        descending: false,
    };
    assert!(
        guarded
            .list_documents_filtered("links", &by_key("e"), None, None, None)
            .await
            .is_err()
    );
    let found = guarded
        .list_documents_sorted("links", &[], &sort, None, 1)
        .await;
    assert!(found.is_err(), "{found:?}");
}
