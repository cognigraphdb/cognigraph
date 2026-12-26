//! Conformance suite for `GraphBackend` implementations.
//!
//! Backend crates call these functions from their tests so every backend
//! exposes the same observable semantics. Each function creates its own
//! collections under the given prefix and drops them afterwards, so the
//! suite is safe to run against a database that holds other data.
//!
//! Storage-mode-specific behavior is tested in the Native backend crate
//! alongside these shared semantic contracts.

use serde_json::json;

use crate::error::CogniGraphError;
use crate::traits::GraphBackend;
use crate::types::{
    BatchOp, CollectionType, Direction, EdgeSource, IndexDef, IndexType, TraversalOpts,
    VectorSearchOpts,
};

mod traversal;
pub use traversal::{
    traversal_confidence_contract, traversal_edge_sources_contract,
    traversal_unique_vertices_contract,
};

mod path_target;
pub use path_target::traversal_target_contract;

mod edge_lookup;
pub use edge_lookup::{edge_keys_contract, edge_lookup_contract};

mod edge_page;
pub use edge_page::edge_page_contract;
mod vector_filter;
pub use vector_filter::vector_filter_contract;
mod vector_query;
pub use vector_query::vector_query_contract;
mod vector_range;
pub use vector_range::vector_range_contract;

mod equality_lookup;
pub use equality_lookup::equality_lookup_contract;
mod index_declaration;
pub use index_declaration::index_declaration_contract;
mod filtered_limit;
pub use filtered_limit::filtered_limit_contract;

mod batch_upsert;
pub use batch_upsert::batch_upsert_contract;
mod batch_visibility;
pub use batch_visibility::batch_visibility_contract;

mod no_access;
#[doc(hidden)]
pub use no_access::NoAccessBackend;

/// Document create/get/update/replace/delete/list semantics.
pub async fn document_crud_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_docs");
    backend.drop_collection(&col).await.ok();
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();

    let id = backend
        .create_document(&col, json!({ "_key": "one", "title": "One" }))
        .await
        .unwrap();
    assert_eq!(id.full_id(), format!("{col}/one"));

    let doc = backend.get_document(&col, "one").await.unwrap().unwrap();
    assert_eq!(doc["title"], json!("One"));

    let updated = backend
        .update_document(&col, "one", json!({ "extra": true }))
        .await
        .unwrap();
    assert_eq!(updated["title"], json!("One"), "update must merge");
    assert_eq!(updated["extra"], json!(true));

    let replaced = backend
        .replace_document(&col, "one", json!({ "title": "Two" }))
        .await
        .unwrap();
    assert_eq!(replaced["title"], json!("Two"));
    assert!(
        replaced.get("extra").is_none_or(serde_json::Value::is_null),
        "replace must not merge"
    );

    let listed = backend.list_documents(&col, Some(10), None).await.unwrap();
    assert_eq!(listed.len(), 1);

    // What an insert returns is what a read returns, in full.
    for doc in [
        json!({ "_key": "two", "embedding": [1.0, 0.0], "n": 1.0 }),
        json!({ "title": "A key of the store's choice" }),
    ] {
        let stored = backend.insert_document(&col, doc).await.unwrap();
        let key = stored["_key"].as_str().unwrap();
        assert_eq!(stored["_id"], json!(format!("{col}/{key}")));
        let read = backend.get_document(&col, key).await.unwrap();
        assert_eq!(read.as_ref(), Some(&stored));
    }

    assert!(backend.delete_document(&col, "one").await.unwrap());
    assert!(!backend.delete_document(&col, "one").await.unwrap());
    assert!(backend.get_document(&col, "one").await.unwrap().is_none());

    backend.drop_collection(&col).await.unwrap();
}

/// The first document or edge write materializes a missing collection with
/// the corresponding collection type.
pub async fn implicit_collection_creation_contract(backend: &dyn GraphBackend, prefix: &str) {
    let docs = format!("{prefix}_implicit_docs");
    let rels = format!("{prefix}_implicit_rels");
    let upsert_rels = format!("{prefix}_implicit_upsert_rels");
    backend.drop_collection(&upsert_rels).await.ok();
    backend.drop_collection(&rels).await.ok();
    backend.drop_collection(&docs).await.ok();

    let doc_id = backend
        .create_document(&docs, json!({ "_key": "one", "title": "One" }))
        .await
        .unwrap();
    assert_eq!(doc_id.full_id(), format!("{docs}/one"));
    assert!(backend.get_document(&docs, "one").await.unwrap().is_some());

    let edge_id = backend
        .create_edge(
            &rels,
            json!({
                "_key": "self",
                "_from": doc_id.full_id(),
                "_to": doc_id.full_id(),
                "relation_type": "self"
            }),
        )
        .await
        .unwrap();
    assert_eq!(edge_id.full_id(), format!("{rels}/self"));
    let edges = backend
        .get_edges(&rels, &doc_id.full_id(), Direction::Any)
        .await
        .unwrap();
    assert_eq!(edges.len(), 1);

    let first = backend
        .upsert_edge(
            &upsert_rels,
            &doc_id.full_id(),
            &doc_id.full_id(),
            "upserted_self",
            json!({ "weight": 1 }),
        )
        .await
        .unwrap();
    let second = backend
        .upsert_edge(
            &upsert_rels,
            &doc_id.full_id(),
            &doc_id.full_id(),
            "upserted_self",
            json!({ "weight": 2 }),
        )
        .await
        .unwrap();
    assert_eq!(first["_key"], second["_key"]);
    assert_eq!(second["weight"], json!(2));
    let upserted_edges = backend
        .get_edges(&upsert_rels, &doc_id.full_id(), Direction::Any)
        .await
        .unwrap();
    assert_eq!(upserted_edges.len(), 1);

    backend.drop_collection(&upsert_rels).await.unwrap();
    backend.drop_collection(&rels).await.unwrap();
    backend.drop_collection(&docs).await.unwrap();
}

/// An omitted list limit is an unbounded scan, including when an offset is
/// supplied. This guards backends against silently substituting a page-size
/// default and also exercises the default filtered-scan implementation.
pub async fn unbounded_scan_contract(backend: &dyn GraphBackend, prefix: &str) {
    use crate::types::{FieldPredicate, PredicateOp};

    const ROW_COUNT: usize = 101;

    let col = format!("{prefix}_unbounded");
    backend.drop_collection(&col).await.ok();
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();

    for index in 0..ROW_COUNT {
        backend
            .create_document(
                &col,
                json!({
                    "_key": format!("row_{index:03}"),
                    "included": true,
                }),
            )
            .await
            .unwrap();
    }

    let rows = backend.list_documents(&col, None, None).await.unwrap();
    assert_eq!(rows.len(), ROW_COUNT, "None must not imply a row cap");

    let rows = backend.list_documents(&col, None, Some(100)).await.unwrap();
    assert_eq!(rows.len(), 1, "an offset without a limit remains unbounded");

    let rows = backend
        .list_documents_filtered(
            &col,
            &[FieldPredicate {
                path: vec!["included".into()],
                op: PredicateOp::Eq,
                value: json!(true),
            }],
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        rows.len(),
        ROW_COUNT,
        "an unbounded filtered scan must inspect every row"
    );

    backend.drop_collection(&col).await.unwrap();
}

/// Creating a document whose `_key` already exists is a conflict, and the
/// original document survives.
pub async fn create_conflict_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_conflict");
    backend.drop_collection(&col).await.ok();
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();

    backend
        .create_document(&col, json!({ "_key": "dup", "title": "Original" }))
        .await
        .unwrap();
    let err = backend
        .create_document(&col, json!({ "_key": "dup", "title": "Clone" }))
        .await
        .unwrap_err();
    assert!(
        matches!(err, CogniGraphError::DocumentConflict(_)),
        "expected DocumentConflict, got {err:?}"
    );
    let doc = backend.get_document(&col, "dup").await.unwrap().unwrap();
    assert_eq!(doc["title"], json!("Original"));

    backend.drop_collection(&col).await.unwrap();
}

/// Updating a document in a collection that does not exist reports
/// `CollectionNotFound` and must not create the collection as a side effect.
pub async fn missing_collection_update_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_absent");
    backend.drop_collection(&col).await.ok();

    let err = backend
        .update_document(&col, "k", json!({ "x": 1 }))
        .await
        .unwrap_err();
    assert!(
        matches!(err, CogniGraphError::CollectionNotFound(_)),
        "expected CollectionNotFound, got {err:?}"
    );
    assert!(
        backend.list_documents(&col, None, None).await.is_err(),
        "failed update must not create the collection"
    );
}

/// Edge directionality and traversal depth semantics, including the
/// depth-0 start vertex.
pub async fn edges_and_traversal_contract(backend: &dyn GraphBackend, prefix: &str) {
    let docs = format!("{prefix}_verts");
    let rels = format!("{prefix}_rels");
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

    for key in ["a", "b", "c"] {
        backend
            .create_document(&docs, json!({ "_key": key }))
            .await
            .unwrap();
    }
    backend
        .create_edge(
            &rels,
            json!({
                "_from": format!("{docs}/a"),
                "_to": format!("{docs}/b"),
                "relation_type": "r",
                "confidence": 0.9
            }),
        )
        .await
        .unwrap();
    backend
        .create_edge(
            &rels,
            json!({
                "_from": format!("{docs}/b"),
                "_to": format!("{docs}/c"),
                "relation_type": "r",
                "confidence": 0.8
            }),
        )
        .await
        .unwrap();

    let out = backend
        .get_edges(&rels, &format!("{docs}/a"), Direction::Outbound)
        .await
        .unwrap();
    assert_eq!(out.len(), 1);
    let inbound = backend
        .get_edges(&rels, &format!("{docs}/b"), Direction::Inbound)
        .await
        .unwrap();
    assert_eq!(inbound.len(), 1);
    let any = backend
        .get_edges(&rels, &format!("{docs}/b"), Direction::Any)
        .await
        .unwrap();
    assert_eq!(any.len(), 2);

    let paths = backend
        .traverse(
            &format!("{docs}/a"),
            &TraversalOpts {
                max_depth: 2,
                min_depth: 0,
                edges: vec![EdgeSource::new(rels.clone(), Direction::Outbound)],
                min_confidence: None,
                path_decay: 0.8,
                unique_vertices: Default::default(),
                target: None,
            },
        )
        .await
        .unwrap();
    let depths: Vec<usize> = paths.iter().map(|path| path.depth).collect();
    assert!(depths.contains(&0), "depth 0 must include the start vertex");
    assert!(depths.contains(&1));
    assert!(depths.contains(&2));
    let depth0 = paths.iter().find(|path| path.depth == 0).unwrap();
    assert!(depth0.edges.is_empty());
    assert!((depth0.score - 1.0).abs() < 1e-12);

    let depth1 = paths.iter().find(|path| path.depth == 1).unwrap();
    assert!(
        (depth1.score - 0.9 * 0.8).abs() < 1e-12,
        "depth-1 score must include edge confidence and one decay: {}",
        depth1.score
    );
    let depth2 = paths.iter().find(|path| path.depth == 2).unwrap();
    assert!(
        (depth2.score - 0.9 * 0.8 * 0.8_f64.powi(2)).abs() < 1e-12,
        "depth-2 score must include every edge confidence and decay per hop: {}",
        depth2.score
    );

    backend.drop_collection(&rels).await.unwrap();
    backend.drop_collection(&docs).await.unwrap();
}

/// Vector search returns hits in descending score order, respects the
/// limit, and puts the best match first.
pub async fn vector_search_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_vecs");
    backend.drop_collection(&col).await.ok();
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();

    for (key, embedding) in [
        ("a", json!([1.0, 0.0])),
        ("b", json!([0.6, 0.8])),
        ("c", json!([0.0, 1.0])),
    ] {
        backend
            .create_document(&col, json!({ "_key": key, "embedding": embedding }))
            .await
            .unwrap();
    }

    let hits = backend
        .vector_search(
            &col,
            &[1.0, 0.0],
            &VectorSearchOpts {
                threshold: Some(0.0),
                limit: 2,
                model_name: None,
                filter: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits[0].score >= hits[1].score);
    assert_eq!(hits[0].document["_key"], json!("a"));

    backend.drop_collection(&col).await.unwrap();
}

/// Filtered scan (filter pushdown): predicates apply with CGQL semantics
/// (numeric value equality, missing path = null, mixed types never order),
/// paging applies after filtering, projection keeps `_key`/`_id`.
pub async fn filtered_scan_contract(backend: &dyn GraphBackend, prefix: &str) {
    use crate::types::{FieldPredicate, PredicateOp};
    let col = format!("{prefix}_filtered");
    let _ = backend.drop_collection(&col).await;
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();
    for (key, doc) in [
        ("a", json!({"_key": "a", "n": 2, "tag": "x", "extra": true})),
        ("b", json!({"_key": "b", "n": 2.0, "tag": "y"})),
        ("c", json!({"_key": "c", "n": 10, "tag": "x"})),
        ("d", json!({"_key": "d", "tag": "x"})), // n missing -> null
    ] {
        let _ = key;
        backend.create_document(&col, doc).await.unwrap();
    }
    let keys = |rows: Vec<serde_json::Value>| -> Vec<String> {
        let mut keys: Vec<String> = rows
            .iter()
            .filter_map(|d| d.get("_key").and_then(serde_json::Value::as_str))
            .map(str::to_string)
            .collect();
        keys.sort();
        keys
    };

    // Numeric value equality: stored int 2 and stored float 2.0 both match.
    let pred = |op, value| {
        vec![FieldPredicate {
            path: vec!["n".into()],
            op,
            value,
        }]
    };
    let rows = backend
        .list_documents_filtered(&col, &pred(PredicateOp::Eq, json!(2.0)), None, None, None)
        .await
        .unwrap();
    assert_eq!(keys(rows), ["a", "b"], "numeric value equality");

    // Missing path reads null: never orders, but equals null.
    let rows = backend
        .list_documents_filtered(&col, &pred(PredicateOp::Ge, json!(0)), None, None, None)
        .await
        .unwrap();
    assert_eq!(keys(rows), ["a", "b", "c"], "null never orders");
    let rows = backend
        .list_documents_filtered(&col, &pred(PredicateOp::Eq, json!(null)), None, None, None)
        .await
        .unwrap();
    assert_eq!(keys(rows), ["d"], "missing field equals null");

    // IN pushdown: membership by CGQL value equality.
    let rows = backend
        .list_documents_filtered(
            &col,
            &pred(PredicateOp::In, json!([2.0, 10])),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(keys(rows), ["a", "b", "c"], "IN matches by numeric value");

    // Conjunction + paging AFTER filtering + projection contract.
    let predicates = vec![
        FieldPredicate {
            path: vec!["tag".into()],
            op: PredicateOp::Eq,
            value: json!("x"),
        },
        FieldPredicate {
            path: vec!["n".into()],
            op: PredicateOp::Ge,
            value: json!(1),
        },
    ];
    let fields = ["n".to_string()];
    let rows = backend
        .list_documents_filtered(&col, &predicates, Some(&fields), Some(1), Some(1))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "offset 1 limit 1 after filtering (a, c)");
    let row = &rows[0];
    assert!(row.get("_key").is_some(), "projection keeps _key");
    assert!(row.get("n").is_some(), "projection keeps requested field");

    backend.drop_collection(&col).await.unwrap();
}

/// Keyset scan semantics: pages are ordered by `_key`, the cursor is
/// exclusive, insertion order is irrelevant, and projection preserves the
/// identity fields required to continue the scan.
pub async fn after_key_scan_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_after_key");
    let _ = backend.drop_collection(&col).await;
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();

    for key in ["delta", "alpha", "charlie", "bravo"] {
        backend
            .create_document(
                &col,
                json!({
                    "_key": key,
                    "marker": format!("marker-{key}"),
                    "unrequested": true,
                }),
            )
            .await
            .unwrap();
    }

    let fields = ["marker".to_string()];
    let first = backend
        .list_documents_after_key(&col, None, &fields, 2)
        .await
        .unwrap();
    assert_eq!(
        first
            .iter()
            .map(|row| row["_key"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["alpha", "bravo"]
    );
    assert!(first.iter().all(|row| row.get("_id").is_some()));
    assert!(first.iter().all(|row| row.get("marker").is_some()));

    let second = backend
        .list_documents_after_key(&col, Some("bravo"), &fields, 2)
        .await
        .unwrap();
    assert_eq!(
        second
            .iter()
            .map(|row| row["_key"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["charlie", "delta"]
    );

    let between = backend
        .list_documents_after_key(&col, Some("c"), &fields, 10)
        .await
        .unwrap();
    assert_eq!(
        between
            .iter()
            .map(|row| row["_key"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["charlie", "delta"]
    );
    assert!(
        backend
            .list_documents_after_key(&col, Some("delta"), &fields, 10)
            .await
            .unwrap()
            .is_empty()
    );

    backend.drop_collection(&col).await.unwrap();
}

/// Unique constraints: declared per document collection, persisted,
/// enforced on every write path before anything is stored, and lifted by
/// dropping the index.
pub async fn unique_index_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_unique");
    backend.drop_collection(&col).await.ok();
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();
    let email = IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["email".into()],
        unique: true,
        sparse: false,
        name: None,
    };
    backend.ensure_index(&col, &email).await.unwrap();
    // Idempotent: the same definition again is a success, not a duplicate.
    backend.ensure_index(&col, &email).await.unwrap();
    let listed = backend.list_indexes(&col).await.unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].name.as_deref(), Some("email_unique"));
    assert!(listed[0].unique);

    backend
        .create_document(&col, json!({ "_key": "a", "email": "x@y" }))
        .await
        .unwrap();
    let err = backend
        .create_document(&col, json!({ "_key": "b", "email": "x@y" }))
        .await
        .unwrap_err();
    match err {
        CogniGraphError::UniqueViolation {
            collection,
            index,
            existing,
        } => {
            assert_eq!(collection, col);
            assert_eq!(index, "email_unique");
            assert_eq!(existing, "a");
        }
        other => panic!("expected UniqueViolation, got {other:?}"),
    }
    assert!(backend.get_document(&col, "b").await.unwrap().is_none());

    // Update and replace are checked too; a document may keep its own value.
    backend
        .create_document(&col, json!({ "_key": "b", "email": "other" }))
        .await
        .unwrap();
    for attempt in [
        backend
            .update_document(&col, "b", json!({ "email": "x@y" }))
            .await,
        backend
            .replace_document(&col, "b", json!({ "email": "x@y" }))
            .await,
    ] {
        assert!(
            matches!(attempt, Err(CogniGraphError::UniqueViolation { .. })),
            "{attempt:?}"
        );
    }
    assert_eq!(
        backend.get_document(&col, "b").await.unwrap().unwrap()["email"],
        json!("other")
    );
    backend
        .update_document(&col, "a", json!({ "email": "x@y", "note": 1 }))
        .await
        .unwrap();
    // Changing the value frees it for another document.
    backend
        .update_document(&col, "a", json!({ "email": "moved" }))
        .await
        .unwrap();
    backend
        .create_document(&col, json!({ "_key": "c", "email": "x@y" }))
        .await
        .unwrap();

    // Non-sparse: a missing field indexes as null, so only one such document.
    backend
        .create_document(&col, json!({ "_key": "d" }))
        .await
        .unwrap();
    assert!(matches!(
        backend.create_document(&col, json!({ "_key": "e" })).await,
        Err(CogniGraphError::UniqueViolation { .. })
    ));
    // Sparse: documents without the field are exempt.
    let code = IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["code".into()],
        unique: true,
        sparse: true,
        name: Some("code".into()),
    };
    backend.ensure_index(&col, &code).await.unwrap();
    backend
        .create_document(&col, json!({ "_key": "e" }))
        .await
        .unwrap_err();
    backend
        .create_document(&col, json!({ "_key": "f", "email": "f", "code": 7 }))
        .await
        .unwrap();
    assert!(matches!(
        backend
            .create_document(&col, json!({ "_key": "g", "email": "g", "code": 7 }))
            .await,
        Err(CogniGraphError::UniqueViolation { index, .. }) if index == "code"
    ));

    // Atomic batches: a violating op leaves nothing behind; order matters.
    if backend.supports_atomic_batches() {
        let err = backend
            .execute_batch(vec![
                BatchOp::Insert {
                    collection: col.clone(),
                    doc: json!({ "_key": "h", "email": "z" }),
                },
                BatchOp::Insert {
                    collection: col.clone(),
                    doc: json!({ "_key": "i", "email": "z" }),
                },
            ])
            .await
            .unwrap_err();
        assert!(
            matches!(err, CogniGraphError::UniqueViolation { .. }),
            "{err:?}"
        );
        assert!(backend.get_document(&col, "h").await.unwrap().is_none());
        backend
            .execute_batch(vec![
                BatchOp::Update {
                    collection: col.clone(),
                    key: "c".into(),
                    merge: json!({ "email": "q" }),
                },
                BatchOp::Insert {
                    collection: col.clone(),
                    doc: json!({ "_key": "h", "email": "x@y" }),
                },
            ])
            .await
            .unwrap();
    }

    // Dropping the constraint lifts it; dropping twice reports absence.
    assert!(backend.drop_index(&col, "email_unique").await.unwrap());
    assert!(!backend.drop_index(&col, "email_unique").await.unwrap());
    backend
        .create_document(&col, json!({ "_key": "j", "email": "moved" }))
        .await
        .unwrap();
    // Declaring over existing duplicates is refused and stores nothing.
    let err = backend.ensure_index(&col, &email).await.unwrap_err();
    assert!(
        matches!(err, CogniGraphError::UniqueViolation { .. }),
        "{err:?}"
    );
    assert!(
        backend
            .list_indexes(&col)
            .await
            .unwrap()
            .iter()
            .all(|i| i.name.as_deref() != Some("email_unique"))
    );

    // Compound and nested fields.
    let pair = IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["oauth.provider".into(), "oauth.id".into()],
        unique: true,
        sparse: true,
        name: Some("oauth".into()),
    };
    backend.ensure_index(&col, &pair).await.unwrap();
    backend
        .create_document(
            &col,
            json!({ "_key": "k", "oauth": { "provider": "gh", "id": 1 } }),
        )
        .await
        .unwrap();
    assert!(matches!(
        backend
            .create_document(
                &col,
                json!({ "_key": "l", "oauth": { "provider": "gh", "id": 1 } })
            )
            .await,
        Err(CogniGraphError::UniqueViolation { index, .. }) if index == "oauth"
    ));
    backend
        .create_document(
            &col,
            json!({ "_key": "l", "oauth": { "provider": "gh", "id": "1" } }),
        )
        .await
        .unwrap();

    // Refusals before any storage change.
    let edges = format!("{prefix}_unique_edges");
    backend.drop_collection(&edges).await.ok();
    backend
        .ensure_collection(&edges, CollectionType::Edge)
        .await
        .unwrap();
    assert!(matches!(
        backend.ensure_index(&edges, &email).await,
        Err(CogniGraphError::ValidationError(_))
    ));
    // A non-unique declaration is recorded on any collection type and is
    // never enforced.
    let declared = IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["_from".into(), "relation_type".into()],
        unique: false,
        sparse: false,
        name: Some("by_from".into()),
    };
    backend.ensure_index(&edges, &declared).await.unwrap();
    assert_eq!(
        backend.list_indexes(&edges).await.unwrap()[0]
            .name
            .as_deref(),
        Some("by_from")
    );
    for bad in [
        IndexDef {
            index_type: IndexType::Fulltext,
            fields: vec!["email".into()],
            unique: true,
            sparse: false,
            name: None,
        },
        IndexDef {
            index_type: IndexType::Persistent,
            fields: vec![],
            unique: true,
            sparse: false,
            name: None,
        },
        IndexDef {
            index_type: IndexType::Persistent,
            fields: vec!["email".into()],
            unique: false,
            sparse: false,
            name: Some("code".into()),
        },
    ] {
        assert!(
            matches!(
                backend.ensure_index(&col, &bad).await,
                Err(CogniGraphError::ValidationError(_))
            ),
            "{bad:?}"
        );
    }

    backend.drop_collection(&edges).await.unwrap();
    backend.drop_collection(&col).await.unwrap();
    assert!(backend.list_indexes(&col).await.unwrap().is_empty());
}

/// Run the full conformance suite with a shared prefix.
pub async fn run_all(backend: &dyn GraphBackend, prefix: &str) {
    document_crud_contract(backend, prefix).await;
    implicit_collection_creation_contract(backend, prefix).await;
    unbounded_scan_contract(backend, prefix).await;
    create_conflict_contract(backend, prefix).await;
    missing_collection_update_contract(backend, prefix).await;
    edges_and_traversal_contract(backend, prefix).await;
    edge_lookup_contract(backend, prefix).await;
    edge_keys_contract(backend, prefix).await;
    edge_page_contract(backend, prefix).await;
    traversal_confidence_contract(backend, prefix).await;
    traversal_unique_vertices_contract(backend, prefix).await;
    traversal_edge_sources_contract(backend, prefix).await;
    traversal_target_contract(backend, prefix).await;
    vector_search_contract(backend, prefix).await;
    vector_query_contract(backend, prefix).await;
    vector_range_contract(backend, prefix).await;
    vector_filter_contract(backend, prefix).await;
    filtered_scan_contract(backend, prefix).await;
    after_key_scan_contract(backend, prefix).await;
    unique_index_contract(backend, prefix).await;
    equality_lookup_contract(backend, prefix).await;
    index_declaration_contract(backend, prefix).await;
    filtered_limit_contract(backend, prefix).await;
    batch_upsert_contract(backend, prefix).await;
    batch_visibility_contract(backend, prefix).await;
}
