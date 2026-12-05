//! An equality filter returns exactly what a scan would, whether a backend
//! answers it from a unique index, from the primary key or by scanning:
//! present, absent, null, sparse-exempt and integer-versus-float values,
//! nested paths, literal dotted keys, paging and writes after a lookup.

use serde_json::{Value, json};

use crate::error::CogniGraphError;
use crate::traits::GraphBackend;
use crate::types::{CollectionType, FieldPredicate, IndexDef, IndexType, PredicateOp};

fn eq(path: &[&str], value: Value) -> FieldPredicate {
    FieldPredicate {
        path: path.iter().map(|p| p.to_string()).collect(),
        op: PredicateOp::Eq,
        value,
    }
}

fn unique(fields: &[&str], sparse: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: fields.iter().map(|f| f.to_string()).collect(),
        unique: true,
        sparse,
        name: None,
    }
}

fn keys_of(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .map(|row| row["_key"].as_str().unwrap().to_string())
        .collect()
}

/// The keys a scan returns for `predicates`, in the backend's scan order.
async fn scanned(
    backend: &dyn GraphBackend,
    col: &str,
    predicates: &[FieldPredicate],
) -> Vec<String> {
    let all = backend.list_documents(col, None, None).await.unwrap();
    let rows: Vec<Value> = all
        .into_iter()
        .filter(|doc| predicates.iter().all(|p| p.matches(doc)))
        .collect();
    keys_of(&rows)
}

async fn filtered(
    backend: &dyn GraphBackend,
    col: &str,
    predicates: &[FieldPredicate],
    limit: Option<usize>,
    offset: Option<usize>,
) -> Vec<String> {
    let rows = backend
        .list_documents_filtered(col, predicates, None, limit, offset)
        .await
        .unwrap();
    keys_of(&rows)
}

async fn same_as_scan(backend: &dyn GraphBackend, col: &str, predicates: &[FieldPredicate]) {
    let expected = scanned(backend, col, predicates).await;
    assert_eq!(
        filtered(backend, col, predicates, None, None).await,
        expected,
        "{predicates:?}"
    );
}

pub async fn equality_lookup_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_eq_lookup");
    backend.drop_collection(&col).await.ok();
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_index(&col, &unique(&["code"], true))
        .await
        .unwrap();
    backend
        .ensure_index(&col, &unique(&["p.h"], true))
        .await
        .unwrap();
    backend
        .ensure_index(&col, &unique(&["mail"], false))
        .await
        .unwrap();
    // A compound constraint never answers a single-field equality alone.
    backend
        .ensure_index(&col, &unique(&["x", "y"], true))
        .await
        .unwrap();

    let big = 9_007_199_254_740_993_u64; // 2^53 + 1: reads as 2^53 in f64
    let docs = [
        json!({"_key": "s", "code": "a", "mail": "s@x", "x": 1, "y": 1}),
        json!({"_key": "i7", "code": 7, "mail": "i7@x", "x": 1, "y": 2}),
        json!({"_key": "f7", "code": 7.0, "mail": "f7@x"}),
        json!({"_key": "f25", "code": 2.5, "mail": "f25@x"}),
        json!({"_key": "z", "code": 0, "mail": "z@x"}),
        json!({"_key": "fz", "code": 0.0, "mail": "fz@x"}),
        json!({"_key": "nz", "code": -0.0, "mail": "nz@x"}),
        json!({"_key": "neg", "code": -3, "mail": "neg@x"}),
        json!({"_key": "t", "code": true, "mail": "t@x"}),
        json!({"_key": "str7", "code": "7", "mail": "str7@x"}),
        json!({"_key": "nul", "code": null, "mail": "nul@x"}),
        json!({"_key": "obj", "code": {"k": 1}, "mail": "obj@x"}),
        json!({"_key": "arr", "code": [1, 2], "mail": "arr@x"}),
        json!({"_key": "b53", "code": big, "mail": "b53@x"}),
        json!({"_key": "f53", "code": 9_007_199_254_740_992.0, "mail": "f53@x"}),
        json!({"_key": "max", "code": u64::MAX, "mail": "max@x"}),
        json!({"_key": "nest", "p": {"h": "deep"}, "mail": "nest@x"}),
        json!({"_key": "lit", "p.h": "deep", "mail": "lit@x"}),
        json!({"_key": "pstr", "p": "flat"}),
    ];
    for doc in docs {
        backend.create_document(&col, doc).await.unwrap();
    }

    let probes = [
        json!("a"),
        json!("A"),
        json!(7),
        json!(7.0),
        json!("7"),
        json!(2.5),
        json!(0),
        json!(0.0),
        json!(-0.0),
        json!(-3),
        json!(-3.0),
        json!(true),
        json!(false),
        json!(null),
        json!({"k": 1}),
        json!({"k": 1.0}),
        json!([1, 2]),
        json!(big),
        json!(9_007_199_254_740_992_u64),
        json!(9_007_199_254_740_992.0),
        json!(u64::MAX),
        json!(1.8446744073709552e19),
        json!(i64::MIN),
        json!(1e300),
        json!("missing"),
    ];
    for probe in &probes {
        same_as_scan(backend, &col, &[eq(&["code"], probe.clone())]).await;
    }
    // A null probe on a non-sparse constraint: absent and null both match.
    same_as_scan(backend, &col, &[eq(&["mail"], json!(null))]).await;
    same_as_scan(backend, &col, &[eq(&["mail"], json!("z@x"))]).await;

    // A nested path and a literal key that happens to contain a dot.
    same_as_scan(backend, &col, &[eq(&["p", "h"], json!("deep"))]).await;
    same_as_scan(backend, &col, &[eq(&["p.h"], json!("deep"))]).await;
    same_as_scan(backend, &col, &[eq(&["p", "h"], json!(null))]).await;
    assert_eq!(
        filtered(backend, &col, &[eq(&["p", "h"], json!("deep"))], None, None).await,
        ["nest"]
    );
    assert_eq!(
        filtered(backend, &col, &[eq(&["p.h"], json!("deep"))], None, None).await,
        ["lit"]
    );

    // Other predicates still apply to the looked-up document.
    same_as_scan(
        backend,
        &col,
        &[eq(&["code"], json!("a")), eq(&["mail"], json!("other"))],
    )
    .await;
    same_as_scan(
        backend,
        &col,
        &[
            eq(&["mail"], json!("i7@x")),
            FieldPredicate {
                path: vec!["code".into()],
                op: PredicateOp::Gt,
                value: json!(5),
            },
        ],
    )
    .await;
    same_as_scan(backend, &col, &[eq(&["x"], json!(1)), eq(&["y"], json!(2))]).await;

    // Paging applies after the lookup, in scan order.
    let zeros = scanned(backend, &col, &[eq(&["code"], json!(0))]).await;
    assert_eq!(zeros.len(), 3, "0, 0.0 and -0.0 are all equal to 0");
    for (limit, offset) in [
        (Some(1), None),
        (Some(1), Some(1)),
        (None, Some(2)),
        (None, Some(3)),
    ] {
        let start = offset.unwrap_or(0).min(zeros.len());
        let end = limit.map_or(zeros.len(), |l| (start + l).min(zeros.len()));
        assert_eq!(
            filtered(backend, &col, &[eq(&["code"], json!(0))], limit, offset).await,
            zeros[start..end].to_vec(),
            "limit {limit:?} offset {offset:?}"
        );
    }

    // The primary key.
    for key in ["s", "nest", "absent", ""] {
        same_as_scan(backend, &col, &[eq(&["_key"], json!(key))]).await;
    }
    same_as_scan(backend, &col, &[eq(&["_key"], json!(7))]).await;
    same_as_scan(backend, &col, &[eq(&["_key"], json!(null))]).await;
    same_as_scan(
        backend,
        &col,
        &[eq(&["_key"], json!("s")), eq(&["code"], json!("b"))],
    )
    .await;
    assert_eq!(
        filtered(backend, &col, &[eq(&["_key"], json!("s"))], None, Some(1)).await,
        Vec::<String>::new()
    );

    // Writes after a lookup are visible to the next one.
    backend
        .update_document(&col, "s", json!({"code": "b"}))
        .await
        .unwrap();
    same_as_scan(backend, &col, &[eq(&["code"], json!("a"))]).await;
    assert_eq!(
        filtered(backend, &col, &[eq(&["code"], json!("b"))], None, None).await,
        ["s"]
    );
    assert!(backend.delete_document(&col, "i7").await.unwrap());
    same_as_scan(backend, &col, &[eq(&["code"], json!(7))]).await;
    backend
        .create_document(&col, json!({"_key": "late", "code": "a", "mail": "late@x"}))
        .await
        .unwrap();
    assert_eq!(
        filtered(backend, &col, &[eq(&["code"], json!("a"))], None, None).await,
        ["late"]
    );
    assert!(backend.drop_index(&col, "code_unique").await.unwrap());
    same_as_scan(backend, &col, &[eq(&["code"], json!("a"))]).await;

    // A missing collection is an error on every path.
    let missing = format!("{prefix}_eq_lookup_missing");
    backend.drop_collection(&missing).await.ok();
    for predicate in [eq(&["_key"], json!("s")), eq(&["code"], json!("a"))] {
        let err = backend
            .list_documents_filtered(&missing, &[predicate], None, None, None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, CogniGraphError::CollectionNotFound(_)),
            "{err:?}"
        );
    }
    backend.drop_collection(&col).await.ok();
}
