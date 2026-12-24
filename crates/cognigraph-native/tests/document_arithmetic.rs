//! An expression over a `DOCUMENT()` field answers from the fetched
//! document, not from the placeholder a read stands on before its fetch:
//! arithmetic on a stored number succeeds in a projection, a filter, a `LET`,
//! a nested read and `EXPLAIN ANALYZE`, and agrees with the in-memory
//! reference engine. A document that does not exist, or lacks the field, reads
//! as null and makes the arithmetic null. A field that is there and is not a
//! number still fails, and so does a query over its memory budget.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, InMemoryDataset, QueryMode, parse_and_execute,
    parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-document-arithmetic-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `c/a.n = 7`, `c/b.ref = "c/a"`, `c/s.n = "seven"`, and `c/r0` to `c/r19`
/// with `n = i` and `ref = "c/a"`.
fn documents() -> Vec<Value> {
    let mut docs = vec![
        json!({"_key": "a", "_id": "c/a", "n": 7}),
        json!({"_key": "b", "_id": "c/b", "ref": "c/a"}),
        json!({"_key": "s", "_id": "c/s", "n": "seven"}),
    ];
    docs.extend(
        (0..20).map(
            |i| json!({"_key": format!("r{i}"), "_id": format!("c/r{i}"), "n": i, "ref": "c/a"}),
        ),
    );
    docs
}

/// `v/a` links to `v/b` through one `e` edge.
fn graph() -> [(&'static str, Vec<Value>); 2] {
    [
        (
            "v",
            vec![
                json!({"_key": "a", "_id": "v/a"}),
                json!({"_key": "b", "_id": "v/b", "w": 3}),
            ],
        ),
        (
            "e",
            vec![json!({"_key": "ab", "_id": "e/ab", "_from": "v/a", "_to": "v/b"})],
        ),
    ]
}

fn reference() -> InMemoryDataset {
    let mut dataset = InMemoryDataset::new().with_collection("c", documents());
    for (name, rows) in graph() {
        dataset.insert_collection(name, rows);
    }
    dataset
}

/// Every `c/rN` id, as a CGQL array.
fn row_ids() -> String {
    let ids: Vec<String> = (0..20).map(|i| format!("\"c/r{i}\"")).collect();
    format!("[{}]", ids.join(", "))
}

async fn native(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    let backend = match mode {
        "memory" => NativeBackend::new(),
        "resident" => NativeBackend::open(&path).unwrap(),
        _ => NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
            .unwrap(),
    };
    backend
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    for mut doc in documents() {
        doc.as_object_mut().unwrap().remove("_id");
        backend.create_document("c", doc).await.unwrap();
    }
    for (name, rows) in graph() {
        let kind = if name == "e" {
            CollectionType::Edge
        } else {
            CollectionType::Document
        };
        backend.ensure_collection(name, kind).await.unwrap();
        for mut doc in rows {
            doc.as_object_mut().unwrap().remove("_id");
            if name == "e" {
                backend.create_edge(name, doc).await.unwrap();
            } else {
                backend.create_document(name, doc).await.unwrap();
            }
        }
    }
    backend
}

async fn on_native(
    backend: &NativeBackend,
    query: &str,
    budget: ExecutionBudget,
) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadOnly,
        budget,
    )
    .await
}

const ANSWERS: &[(&str, &str)] = &[
    (r#"RETURN DOCUMENT("c/a").n + 1"#, "[8]"),
    (r#"RETURN 1 - DOCUMENT("c/a").n"#, "[-6]"),
    (r#"LET x = DOCUMENT("c/a").n * 2 RETURN x"#, "[14]"),
    (
        r#"FOR i IN [1, 2, 3] FILTER DOCUMENT("c/a").n - i > 5 RETURN i"#,
        "[1]",
    ),
    (r#"RETURN DOCUMENT(DOCUMENT("c/b").ref).n + 1"#, "[8]"),
    // Null after the fetch, not only before it.
    (r#"RETURN DOCUMENT("c/none").n + 1"#, "[null]"),
    (
        r#"RETURN DOCUMENT(DOCUMENT("c/b").ref).missing - 1"#,
        "[null]",
    ),
    (r#"RETURN -DOCUMENT("c/a").missing"#, "[null]"),
    (
        r#"FOR k IN ["c/none", "c/a"] RETURN DOCUMENT(k).n * 2"#,
        "[null, 14]",
    ),
    (
        r#"FOR k IN ["c/a", "c/a"] RETURN -DOCUMENT(k).n / 7"#,
        "[-1, -1]",
    ),
    (
        r#"LET r = (FOR i IN [1, 2] RETURN DOCUMENT("c/a").n * i) RETURN r"#,
        "[[7, 14]]",
    ),
    (
        r#"FOR i IN [1, 2] SORT DOCUMENT("c/a").n - i RETURN i"#,
        "[2, 1]",
    ),
    (
        r#"FOR i IN [1, 2] COLLECT k = DOCUMENT("c/a").n + i RETURN k"#,
        "[8, 9]",
    ),
    // The placeholder reaches a later clause through a variable.
    (r#"LET d = DOCUMENT("c/a") RETURN d.n + 1"#, "[8]"),
    // A non-boolean that only a placeholder produces.
    (
        r#"FOR i IN [1] FILTER (DOCUMENT("c/a").n == null ? "no" : true) RETURN i"#,
        "[1]",
    ),
    (
        r#"RETURN NOT (DOCUMENT("c/a").n == null ? "no" : false)"#,
        "[true]",
    ),
    // A correlated traversal answers nothing until it is fetched; a LET in
    // the same body reads its placeholder in the same round.
    (
        r#"FOR s IN ["v/a"] LET w = (FOR x IN 1..1 OUTBOUND s e RETURN x.w) RETURN FIRST(w) + 1"#,
        "[4]",
    ),
    (
        r#"FOR s IN ["v/a"] LET w = (FOR x IN 1..1 OUTBOUND s e RETURN x.w) LET y = FIRST(w) + 1 RETURN y"#,
        "[4]",
    ),
];

/// Many rows, each reading its own document, and a chain through a second
/// read: every row's read is collected in the same round.
fn many_rows() -> [(String, Value); 2] {
    let ids = row_ids();
    [
        (
            format!("FOR k IN {ids} RETURN DOCUMENT(k).n * 2"),
            Value::Array((0..20).map(|i| json!(i * 2)).collect()),
        ),
        (
            format!("FOR k IN {ids} RETURN DOCUMENT(DOCUMENT(k).ref).n - DOCUMENT(k).n"),
            Value::Array((0..20).map(|i| json!(7 - i)).collect()),
        ),
    ]
}

#[tokio::test]
async fn arithmetic_on_a_fetched_field_matches_the_reference_engine() {
    let reference = reference();
    let cases: Vec<(String, Value)> = ANSWERS
        .iter()
        .map(|(query, expected)| (query.to_string(), serde_json::from_str(expected).unwrap()))
        .chain(many_rows())
        .collect();
    for mode in ["memory", "resident", "paged"] {
        let dir = TempDir::new();
        let backend = native(&dir, mode).await;
        for (query, expected) in &cases {
            let (query, expected) = (query.as_str(), expected.clone());
            let referenced = parse_and_execute(query, &reference, &HashMap::new())
                .unwrap_or_else(|e| panic!("reference {query}: {e}"));
            assert_eq!(Value::Array(referenced), expected, "reference {query}");
            let answered = on_native(&backend, query, ExecutionBudget::default())
                .await
                .unwrap_or_else(|e| panic!("{mode} {query}: {e}"));
            assert_eq!(Value::Array(answered), expected, "{mode} {query}");
        }
    }
}

#[tokio::test]
async fn explain_analyze_runs_arithmetic_on_a_fetched_field() {
    let dir = TempDir::new();
    let backend = native(&dir, "resident").await;
    for (query, _) in ANSWERS {
        let report = on_native(
            &backend,
            &format!("EXPLAIN ANALYZE {query}"),
            ExecutionBudget::default(),
        )
        .await
        .unwrap_or_else(|e| panic!("EXPLAIN ANALYZE {query}: {e}"));
        assert!(!report.is_empty(), "{query}");
    }
}

#[tokio::test]
async fn a_final_value_of_the_wrong_type_still_fails() {
    let reference = reference();
    let dir = TempDir::new();
    let backend = native(&dir, "resident").await;
    for query in [
        r#"RETURN DOCUMENT("c/s").n + 1"#,
        r#"FOR k IN ["c/a", "c/s"] RETURN DOCUMENT(k).n * 2"#,
        r#"RETURN DOCUMENT("c/s").n + DOCUMENT("c/none").n"#,
        r#"FOR i IN [1] FILTER (DOCUMENT("c/a").n == 7 ? 7 : true) RETURN i"#,
    ] {
        // A filter's non-boolean is ExpectedBool, an operand's ExpectedNumber.
        let expected = if query.contains("FILTER") {
            ExecutionError::ExpectedBool
        } else {
            ExecutionError::ExpectedNumber
        };
        assert_eq!(
            parse_and_execute(query, &reference, &HashMap::new()).unwrap_err(),
            expected,
            "reference {query}"
        );
        for prefix in ["", "EXPLAIN ANALYZE "] {
            assert_eq!(
                on_native(
                    &backend,
                    &format!("{prefix}{query}"),
                    ExecutionBudget::default()
                )
                .await
                .unwrap_err(),
                expected,
                "{prefix}{query}"
            );
        }
    }
}

#[tokio::test]
async fn a_memory_budget_still_stops_the_query() {
    let dir = TempDir::new();
    let backend = native(&dir, "resident").await;
    let budget = ExecutionBudget {
        max_memory_bytes: Some(64),
        ..ExecutionBudget::default()
    };
    let error = on_native(
        &backend,
        r#"FOR i IN [1, 2, 3, 4, 5, 6, 7, 8] RETURN [DOCUMENT("c/a").n + i, "padding padding padding padding"]"#,
        budget,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, ExecutionError::MemoryBudgetExceeded(64)),
        "{error:?}"
    );
}
