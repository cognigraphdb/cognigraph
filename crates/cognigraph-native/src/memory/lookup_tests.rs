//! Equality filters on `_key` or on a single-field unique index read the
//! matching document only, in every storage mode; a compound unique
//! constraint, unlistable values and unindexed fields scan. Non-unique
//! indexes are covered in `secondary_lookup_tests.rs`.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cognigraph_core::{
    CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-lookup-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn backends(dir: &TempDir) -> Vec<(&'static str, NativeBackend)> {
    vec![
        ("memory", NativeBackend::new()),
        (
            "resident",
            NativeBackend::open(dir.0.join("resident.redb")).unwrap(),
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

fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn eq(path: &[&str], value: Value) -> FieldPredicate {
    FieldPredicate {
        path: path.iter().map(|p| p.to_string()).collect(),
        op: PredicateOp::Eq,
        value,
    }
}

fn index(fields: &[&str], unique: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: fields.iter().map(|f| f.to_string()).collect(),
        unique,
        sparse: true,
        name: None,
    }
}

fn seed(backend: &NativeBackend) {
    block(backend.ensure_collection("people", CollectionType::Document)).unwrap();
    block(backend.ensure_index("people", &index(&["email"], true))).unwrap();
    block(backend.ensure_index("people", &index(&["team"], false))).unwrap();
    block(backend.ensure_index("people", &index(&["a", "b"], true))).unwrap();
    for i in 0..50 {
        block(backend.create_document(
            "people",
            json!({"_key": format!("p{i:02}"), "email": format!("p{i}@x"),
                   "team": i % 3, "n": i, "a": i, "b": i}),
        ))
        .unwrap();
    }
}

/// Keys returned and whether the call scanned.
fn lookup(backend: &NativeBackend, predicates: &[FieldPredicate]) -> (Vec<String>, bool) {
    let before = backend.filtered_scans.load(Ordering::SeqCst);
    let rows =
        block(backend.list_documents_filtered("people", predicates, None, None, None)).unwrap();
    let scanned = backend.filtered_scans.load(Ordering::SeqCst) != before;
    let keys = rows
        .iter()
        .map(|row| row["_key"].as_str().unwrap().to_string())
        .collect();
    (keys, scanned)
}

#[test]
fn a_unique_field_or_key_equality_reads_one_document_without_scanning() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        seed(&backend);
        assert_eq!(
            lookup(&backend, &[eq(&["email"], json!("p7@x"))]),
            (vec!["p07".to_string()], false),
            "{mode}: unique index"
        );
        assert_eq!(
            lookup(&backend, &[eq(&["email"], json!("nobody@x"))]),
            (vec![], false),
            "{mode}: unique index, no holder"
        );
        assert_eq!(
            lookup(&backend, &[eq(&["_key"], json!("p31"))]),
            (vec!["p31".to_string()], false),
            "{mode}: primary key"
        );
        assert_eq!(
            lookup(&backend, &[eq(&["_key"], json!("p99"))]),
            (vec![], false),
            "{mode}: primary key, absent"
        );
        // The looked-up document still has to satisfy every predicate.
        assert_eq!(
            lookup(
                &backend,
                &[eq(&["email"], json!("p7@x")), eq(&["n"], json!(8))]
            ),
            (vec![], false),
            "{mode}: other predicates re-checked"
        );
    }
}

#[test]
fn values_and_paths_an_index_cannot_answer_fall_back_to_the_scan() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        seed(&backend);
        for (label, predicates) in [
            ("compound constraint", vec![eq(&["a"], json!(4))]),
            ("null value", vec![eq(&["email"], json!(null))]),
            ("object value", vec![eq(&["email"], json!({"x": 1}))]),
            ("unindexed field", vec![eq(&["n"], json!(4))]),
            (
                "range only",
                vec![FieldPredicate {
                    path: vec!["email".into()],
                    op: PredicateOp::Gt,
                    value: json!("p"),
                }],
            ),
        ] {
            let (_, scanned) = lookup(&backend, &predicates);
            assert!(scanned, "{mode}: {label} must scan");
        }
    }
}

#[test]
fn a_number_equality_uses_the_index_with_every_spelling_of_its_value() {
    const ABOVE: u64 = 9_007_199_254_740_993;
    const BELOW: u64 = 9_007_199_254_740_992;
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        seed(&backend);
        for (key, email) in [
            ("above", json!(ABOVE)),
            ("below", json!(BELOW)),
            ("seven", json!(7.0)),
            ("zero", json!(-0.0)),
        ] {
            block(backend.create_document("people", json!({"_key": key, "email": email}))).unwrap();
        }
        for (label, probe, expected) in [
            ("integer above 2^53", json!(ABOVE), vec!["above"]),
            ("its neighbour", json!(BELOW), vec!["below"]),
            (
                "the neighbour as a double",
                json!(BELOW as f64),
                vec!["below"],
            ),
            (
                "an integer against a stored double",
                json!(7),
                vec!["seven"],
            ),
            ("zero against a stored -0.0", json!(0), vec!["zero"]),
            ("no holder", json!(ABOVE + 1), vec![]),
        ] {
            assert_eq!(
                lookup(&backend, &[eq(&["email"], probe)]),
                (expected.iter().map(|k| k.to_string()).collect(), false),
                "{mode}: {label}"
            );
        }
    }
}

#[test]
fn the_backend_names_the_index_an_equality_uses() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        seed(&backend);
        let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let name = |collection: &str, p: &[&str], value: Option<Value>| {
            block(backend.equality_index(collection, &path(p), value.as_ref())).unwrap()
        };
        assert_eq!(
            name("people", &["email"], None).as_deref(),
            Some("email_unique"),
            "{mode}"
        );
        assert_eq!(
            name("people", &["email"], Some(json!("x"))).as_deref(),
            Some("email_unique"),
            "{mode}"
        );
        assert_eq!(
            name("people", &["_key"], Some(json!("p01"))).as_deref(),
            Some("primary"),
            "{mode}"
        );
        assert_eq!(
            name("people", &["team"], Some(json!(1))).as_deref(),
            Some("team_idx"),
            "{mode}: non-unique single field"
        );
        for (label, collection, p, value) in [
            ("null", "people", &["email"][..], Some(json!(null))),
            ("array", "people", &["email"][..], Some(json!([1]))),
            ("compound", "people", &["a"][..], None),
            ("unindexed", "people", &["n"][..], None),
            ("key as number", "people", &["_key"][..], Some(json!(1))),
            ("unknown collection", "nobody", &["_key"][..], None),
        ] {
            assert_eq!(name(collection, p, value), None, "{mode}: {label}");
        }
    }
}

#[test]
fn a_dotted_index_field_is_not_a_literal_dotted_key() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        block(backend.ensure_index("nested", &index(&["p.h"], true))).unwrap();
        block(backend.create_document("nested", json!({"_key": "n", "p": {"h": "v"}}))).unwrap();
        block(backend.create_document("nested", json!({"_key": "l", "p.h": "v"}))).unwrap();
        let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            block(backend.equality_index("nested", &path(&["p", "h"]), None))
                .unwrap()
                .as_deref(),
            Some("p.h_unique"),
            "{mode}"
        );
        assert_eq!(
            block(backend.equality_index("nested", &path(&["p.h"]), None)).unwrap(),
            None,
            "{mode}"
        );
        let rows = block(backend.list_documents_filtered(
            "nested",
            &[eq(&["p.h"], json!("v"))],
            None,
            None,
            None,
        ))
        .unwrap();
        assert_eq!(rows.len(), 1, "{mode}");
        assert_eq!(rows[0]["_key"], json!("l"), "{mode}");
    }
}

fn key_in(keys: Value) -> FieldPredicate {
    FieldPredicate {
        path: vec!["_key".into()],
        op: PredicateOp::In,
        value: keys,
    }
}

/// `_key IN [...]` reads the named documents only, in key order and once
/// each, as the scan would return them; elements that cannot be a key match
/// nothing, and the other predicates still apply.
#[test]
fn a_key_membership_reads_the_named_documents_without_scanning() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        seed(&backend);
        assert_eq!(
            lookup(&backend, &[key_in(json!(["p31", "p02", "p99", "p31"]))]),
            (vec!["p02".to_string(), "p31".to_string()], false),
            "{mode}: present, absent and repeated keys"
        );
        assert_eq!(
            lookup(&backend, &[key_in(json!([]))]),
            (vec![], false),
            "{mode}: no keys"
        );
        assert_eq!(
            lookup(&backend, &[key_in(json!([31, null, {"k": 1}, "p05"]))]),
            (vec!["p05".to_string()], false),
            "{mode}: values that are not keys"
        );
        assert_eq!(
            lookup(
                &backend,
                &[key_in(json!(["p03", "p04"])), eq(&["n"], json!(4))]
            ),
            (vec!["p04".to_string()], false),
            "{mode}: other predicates re-checked"
        );
        // A value that is not a list matches nothing, as in the scan.
        let (keys, _) = lookup(&backend, &[key_in(json!("p03"))]);
        assert_eq!(keys, Vec::<String>::new(), "{mode}: not a list");
    }
}
