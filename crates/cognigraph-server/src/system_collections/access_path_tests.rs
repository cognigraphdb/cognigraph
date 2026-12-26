//! What the guard says of how a filter is read: the truth for an ordinary
//! collection, and nothing for a hidden one, not even how large it is.
//! And what it tells of documents without showing one.

use std::sync::Arc;

use cognigraph_core::{
    CogniGraphError, ComparedField, FieldPredicate, GraphBackend, IndexDef, IndexLookup, IndexType,
    OrderedIndex, PredicateOp, SortOrder, Summary,
};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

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

#[tokio::test]
async fn a_hidden_collection_has_no_count_and_no_extremes() {
    let raw = NativeBackend::new();
    for collection in ["_users", "notes"] {
        for key in ["a", "b"] {
            raw.create_document(collection, json!({"_key": key}))
                .await
                .unwrap();
        }
    }
    let guarded = GuardedBackend::new(Arc::new(raw));
    let wanted = [Summary::Count, Summary::Max(vec!["_key".into()])];
    let told = guarded.summarize("notes", &[], &wanted).await.unwrap();
    let told: Vec<Value> = told.unwrap().into_iter().map(|told| told.value).collect();
    assert_eq!(told, [json!(2), json!("b")]);
    let hidden = guarded.summarize("_users", &[], &wanted).await;
    assert!(hidden.is_err(), "{hidden:?}");
    for (collection, known) in [("notes", true), ("_users", false)] {
        let by = guarded.summary_indexes(collection, &[], &wanted).await;
        assert_eq!(by.unwrap().is_some(), known, "{collection}");
    }
}

/// An edge may name a hidden document. No answer without documents lets a
/// caller find out which: those are read, and refused.
#[tokio::test]
async fn an_end_of_an_edge_is_not_told_without_the_edge() {
    let raw = NativeBackend::new();
    for (key, from) in [("e", "_users/a"), ("f", "notes/a"), ("g", "notes/a")] {
        let edge = json!({"_key": key, "_from": from, "_to": "notes/b", "since": 1});
        raw.create_edge("links", edge).await.unwrap();
    }
    for fields in [vec!["_from"], vec!["_to", "_from"], vec!["_from", "since"]] {
        let index = IndexDef {
            index_type: IndexType::Persistent,
            fields: fields.into_iter().map(str::to_string).collect(),
            unique: false,
            sparse: false,
            name: None,
        };
        raw.ensure_index("links", &index).await.unwrap();
    }
    let raw = Arc::new(raw);
    let guarded = GuardedBackend::new(raw.clone());
    let (from, since) = (vec!["_from".to_string()], vec!["since".to_string()]);
    let compare = |path: &str, op, value: Value| FieldPredicate {
        path: vec![path.into()],
        op,
        value,
    };
    let is = |path, value: &str| compare(path, PredicateOp::Eq, json!(value));
    let to_b = || is("_to", "notes/b");
    for (filter, wanted, told) in [
        (vec![], Summary::Count, Some(json!(3))),
        (vec![is("_from", "notes/a")], Summary::Count, Some(json!(2))),
        (
            vec![is("_from", "notes/a")],
            Summary::Min(since),
            Some(json!(1)),
        ),
        (
            vec![to_b(), is("_from", "notes/a")],
            Summary::Count,
            Some(json!(2)),
        ),
        (vec![], Summary::Min(from.clone()), None),
        (vec![to_b()], Summary::Max(from), None),
        (vec![is("_from", "_users/a")], Summary::Count, None),
        (vec![to_b(), is("_from", "_users/a")], Summary::Count, None),
        (
            vec![compare("_from", PredicateOp::Lt, json!("a"))],
            Summary::Count,
            None,
        ),
        (
            vec![compare("_from", PredicateOp::In, json!(["_users/a"]))],
            Summary::Count,
            None,
        ),
    ] {
        let wanted = [wanted];
        // Each of them is known where nothing is hidden.
        let all = raw.summarize("links", &filter, &wanted).await.unwrap();
        assert!(all.is_some(), "{filter:?} {wanted:?}");
        let found = guarded.summarize("links", &filter, &wanted).await.unwrap();
        let found = found.map(|mut found| found[0].value.take());
        assert_eq!(found, told, "{filter:?} {wanted:?}");
        // EXPLAIN knows the constants no more than the store does.
        let compared: Vec<ComparedField> = filter
            .iter()
            .map(|p| ComparedField {
                path: p.path.clone(),
                op: p.op,
            })
            .collect();
        let by = guarded.summary_indexes("links", &compared, &wanted).await;
        let is_equality = compared.iter().all(|c| c.op == PredicateOp::Eq);
        let of_end =
            matches!(&wanted[0], Summary::Min(path) | Summary::Max(path) if path[0] == "_from");
        assert_eq!(
            by.unwrap().is_some(),
            is_equality && !of_end,
            "{filter:?} {wanted:?}"
        );
    }
}

/// A query is refused or answered as it is when it reads the edges, with an
/// index for its ends or without.
#[tokio::test]
async fn a_query_about_the_ends_of_edges_is_refused_as_ever() {
    for indexed in [false, true] {
        let raw = NativeBackend::new();
        for (key, from) in [("e", "_users/a"), ("f", "notes/a")] {
            let edge = json!({"_key": key, "_from": from, "_to": "notes/b", "since": 1});
            raw.create_edge("links", edge).await.unwrap();
        }
        if indexed {
            let index = IndexDef {
                index_type: IndexType::Persistent,
                fields: vec!["_from".into()],
                unique: false,
                sparse: false,
                name: None,
            };
            raw.ensure_index("links", &index).await.unwrap();
        }
        let guarded = GuardedBackend::new(Arc::new(raw));
        for (question, answer) in [
            ("COLLECT WITH COUNT INTO n", Some(2)),
            (
                "FILTER e._from == \"notes/a\" COLLECT WITH COUNT INTO n",
                Some(1),
            ),
            ("COLLECT AGGREGATE n = MAX(e.since)", Some(1)),
            (
                "FILTER e._from == \"_users/a\" COLLECT WITH COUNT INTO n",
                None,
            ),
            ("FILTER e._from < \"a\" COLLECT WITH COUNT INTO n", None),
            (
                "FILTER e._from IN [\"_users/a\"] COLLECT WITH COUNT INTO n",
                None,
            ),
            ("COLLECT AGGREGATE n = MIN(e._from)", None),
        ] {
            let query = format!("FOR e IN links {question} RETURN n");
            let found = guarded.query(&query, Default::default()).await;
            match answer {
                Some(count) => assert_eq!(found.unwrap(), [json!(count)], "{indexed} {query}"),
                None => assert!(
                    matches!(found, Err(CogniGraphError::Forbidden(_))),
                    "{indexed} {query}: {found:?}"
                ),
            }
        }
    }
}
