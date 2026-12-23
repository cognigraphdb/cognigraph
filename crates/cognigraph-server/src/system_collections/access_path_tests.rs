//! What the guard says of how a filter is read: the truth for an ordinary
//! collection, and nothing for a hidden one, not even how large it is.

use std::sync::Arc;

use cognigraph_core::{FieldPredicate, GraphBackend, IndexLookup, PredicateOp};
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
