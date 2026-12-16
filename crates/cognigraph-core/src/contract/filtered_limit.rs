//! `list_documents_filtered` applies `offset` and then `limit` after
//! filtering, the same way whatever answers the filter: the primary key, a
//! key list, a unique index, a non-unique index, edge adjacency or a scan.
//! A limit of zero returns no rows on every path.

use serde_json::{Value, json};

use crate::error::CogniGraphError;
use crate::traits::GraphBackend;
use crate::types::{CollectionType, FieldPredicate, IndexDef, IndexType, PredicateOp};

fn pred(path: &str, op: PredicateOp, value: Value) -> FieldPredicate {
    FieldPredicate {
        path: vec![path.to_string()],
        op,
        value,
    }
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

/// For every limit and offset, the filtered read equals the scan's matches
/// with the offset skipped and the limit taken.
async fn pages_match_scan(
    backend: &dyn GraphBackend,
    col: &str,
    label: &str,
    predicates: &[FieldPredicate],
    matches: usize,
) {
    let all = backend.list_documents(col, None, None).await.unwrap();
    let scanned: Vec<String> = keys_of(
        &all.into_iter()
            .filter(|doc| predicates.iter().all(|p| p.matches(doc)))
            .collect::<Vec<_>>(),
    );
    assert_eq!(scanned.len(), matches, "{label}: fixture matches");
    for limit in [Some(0), Some(1), Some(2), None] {
        for offset in [None, Some(0), Some(1), Some(5)] {
            let rows = backend
                .list_documents_filtered(col, predicates, None, limit, offset)
                .await
                .unwrap();
            let expected: Vec<String> = scanned
                .iter()
                .skip(offset.unwrap_or(0))
                .take(limit.unwrap_or(usize::MAX))
                .cloned()
                .collect();
            assert_eq!(
                keys_of(&rows),
                expected,
                "{label}: limit {limit:?} offset {offset:?}"
            );
        }
    }
}

pub async fn filtered_limit_contract(backend: &dyn GraphBackend, prefix: &str) {
    let docs = format!("{prefix}_limit_docs");
    let rels = format!("{prefix}_limit_rels");
    backend.drop_collection(&rels).await.ok();
    backend.drop_collection(&docs).await.ok();
    backend
        .ensure_collection(&docs, CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection(&rels, CollectionType::Edge)
        .await
        .unwrap();
    backend
        .ensure_index(&docs, &index("u", true))
        .await
        .unwrap();
    backend
        .ensure_index(&docs, &index("g", false))
        .await
        .unwrap();
    for (key, g, x) in [("a", "x", 1), ("b", "x", 1), ("c", "x", 1), ("d", "y", 2)] {
        backend
            .create_document(
                &docs,
                json!({ "_key": key, "u": format!("u{key}"), "g": g, "x": x }),
            )
            .await
            .unwrap();
    }
    for (key, from, to) in [("e1", "a", "b"), ("e2", "a", "c"), ("e3", "b", "c")] {
        backend
            .create_edge(
                &rels,
                json!({
                    "_key": key,
                    "_from": format!("{docs}/{from}"),
                    "_to": format!("{docs}/{to}"),
                    "relation_type": "r",
                }),
            )
            .await
            .unwrap();
    }

    use PredicateOp::{Eq, In};
    let cases: [(&str, &str, FieldPredicate, usize); 6] = [
        ("primary key", &docs, pred("_key", Eq, json!("a")), 1),
        (
            "key list",
            &docs,
            pred("_key", In, json!(["a", "b", "c"])),
            3,
        ),
        ("unique index", &docs, pred("u", Eq, json!("ub")), 1),
        ("non-unique index", &docs, pred("g", Eq, json!("x")), 3),
        ("scan", &docs, pred("x", Eq, json!(1)), 3),
        (
            "adjacency",
            &rels,
            pred("_from", Eq, json!(format!("{docs}/a"))),
            2,
        ),
    ];
    for (label, col, predicate, matches) in &cases {
        pages_match_scan(
            backend,
            col,
            label,
            std::slice::from_ref(predicate),
            *matches,
        )
        .await;
    }
    pages_match_scan(
        backend,
        &rels,
        "adjacency inbound",
        &[pred("_to", Eq, json!(format!("{docs}/c")))],
        2,
    )
    .await;
    // An index narrows by one predicate; the others still apply before the limit.
    pages_match_scan(
        backend,
        &docs,
        "non-unique index with another predicate",
        &[
            pred("g", Eq, json!("x")),
            pred("u", In, json!(["ub", "uc"])),
        ],
        2,
    )
    .await;

    // A missing collection is still an error at a zero limit, on every path.
    let missing = format!("{prefix}_limit_missing");
    backend.drop_collection(&missing).await.ok();
    for predicate in [
        pred("_key", Eq, json!("a")),
        pred("x", Eq, json!(1)),
        pred("_from", Eq, json!("v/a")),
    ] {
        let err = backend
            .list_documents_filtered(&missing, &[predicate], None, Some(0), None)
            .await
            .expect_err("a missing collection is an error");
        assert!(
            matches!(err, CogniGraphError::CollectionNotFound(_)),
            "{err:?}"
        );
    }

    backend.drop_collection(&rels).await.unwrap();
    backend.drop_collection(&docs).await.unwrap();
}
