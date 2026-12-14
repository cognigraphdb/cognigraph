//! A `FOR` source that depends on a `DOCUMENT()` read is judged on the
//! fetched document, not on the placeholder the read stands on before its
//! fetch: a branch that picks an array once the document is known iterates
//! that array, directly, through a `LET` and under `EXPLAIN ANALYZE`, and
//! agrees with the in-memory reference engine. A source that is still a
//! scalar once the document is known, and one built from a document that
//! does not exist, still fail, and the row and memory budgets still stop
//! the query.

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
            "cognigraph-native-document-loop-source-{}",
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

/// `c/a.n = 7`, `c/l.list = [1, 2]`, `c/s.n = "seven"`.
fn documents() -> Vec<Value> {
    vec![
        json!({"_key": "a", "_id": "c/a", "n": 7}),
        json!({"_key": "l", "_id": "c/l", "list": [1, 2]}),
        json!({"_key": "s", "_id": "c/s", "n": "seven"}),
    ]
}

fn reference() -> InMemoryDataset {
    InMemoryDataset::new().with_collection("c", documents())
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
    // The condition is only known once the document is fetched.
    (
        r#"FOR y IN (DOCUMENT("c/a").n == 7 ? [1] : 42) RETURN y"#,
        "[1]",
    ),
    (
        r#"LET n = DOCUMENT("c/a").n + 1 FOR y IN (n == 8 ? [1] : 42) RETURN y"#,
        "[1]",
    ),
    // The source is a variable bound to the conditional.
    (
        r#"LET s = (DOCUMENT("c/a").n == 7 ? [1, 2] : 42) FOR y IN s RETURN y"#,
        "[1, 2]",
    ),
    // A correlated read in a second FOR.
    (
        r#"FOR k IN ["c/a", "c/l"] FOR y IN (DOCUMENT(k).n == 7 ? [k] : []) RETURN y"#,
        r#"["c/a"]"#,
    ),
    // Inside a subquery.
    (
        r#"LET r = (FOR y IN (DOCUMENT("c/a").n == 7 ? [1] : 42) RETURN y) RETURN r"#,
        "[[1]]",
    ),
    // An absent key and a missing document pick their branch on null.
    (
        r#"FOR y IN (DOCUMENT("c/a").missing == null ? [3] : 42) RETURN y"#,
        "[3]",
    ),
    (
        r#"FOR y IN (DOCUMENT("c/none") == null ? [4] : 42) RETURN y"#,
        "[4]",
    ),
    (r#"FOR y IN DOCUMENT("c/a").missing RETURN y"#, "[]"),
    // Controls: a stored array, and a source that never reads.
    (r#"FOR y IN DOCUMENT("c/l").list RETURN y"#, "[1, 2]"),
    (r#"FOR y IN (1 == 1 ? [5] : 42) RETURN y"#, "[5]"),
];

#[tokio::test]
async fn a_source_picked_by_a_fetched_field_matches_the_reference_engine() {
    let reference = reference();
    let mut wrong = Vec::new();
    for mode in ["memory", "resident", "paged"] {
        let dir = TempDir::new();
        let backend = native(&dir, mode).await;
        for (query, expected) in ANSWERS {
            let expected: Value = serde_json::from_str(expected).unwrap();
            let referenced = parse_and_execute(query, &reference, &HashMap::new())
                .unwrap_or_else(|e| panic!("reference {query}: {e}"));
            assert_eq!(Value::Array(referenced), expected, "reference {query}");
            match on_native(&backend, query, ExecutionBudget::default()).await {
                Ok(rows) if Value::Array(rows.clone()) == expected => {}
                other => wrong.push(format!("{mode} {query}: {other:?}")),
            }
            let analyzed = format!("EXPLAIN ANALYZE {query}");
            if let Err(error) = on_native(&backend, &analyzed, ExecutionBudget::default()).await {
                wrong.push(format!("{mode} {analyzed}: {error:?}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} wrong:\n{}",
        wrong.len(),
        6 * ANSWERS.len(),
        wrong.join("\n")
    );
}

#[tokio::test]
async fn a_source_that_stays_a_scalar_still_fails() {
    let reference = reference();
    for mode in ["memory", "resident", "paged"] {
        let dir = TempDir::new();
        let backend = native(&dir, mode).await;
        for query in [
            // The document really picks the scalar branch.
            r#"FOR y IN (DOCUMENT("c/a").n == 5 ? [1] : 42) RETURN y"#,
            r#"LET n = DOCUMENT("c/a").n + 1 FOR y IN (n == 9 ? [1] : 42) RETURN y"#,
            r#"LET s = (DOCUMENT("c/a").n == 5 ? [1] : 42) FOR y IN s RETURN y"#,
            // The fetched field itself is a scalar.
            r#"FOR y IN DOCUMENT("c/a").n RETURN y"#,
            r#"FOR y IN DOCUMENT("c/s").n RETURN y"#,
            // A missing document picks the scalar branch.
            r#"FOR y IN (DOCUMENT("c/none") == null ? 42 : [1]) RETURN y"#,
            r#"FOR k IN ["c/l", "c/a"] FOR y IN (DOCUMENT(k).n == 7 ? 42 : []) RETURN y"#,
        ] {
            assert_eq!(
                parse_and_execute(query, &reference, &HashMap::new()).unwrap_err(),
                ExecutionError::ExpectedArraySource,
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
                    ExecutionError::ExpectedArraySource,
                    "{mode} {prefix}{query}"
                );
            }
        }
    }
}

#[tokio::test]
async fn the_row_and_memory_budgets_still_stop_a_fetched_source() {
    let dir = TempDir::new();
    let backend = native(&dir, "resident").await;
    let rows = ExecutionBudget {
        max_source_rows: Some(3),
        ..ExecutionBudget::default()
    };
    let error = on_native(
        &backend,
        r#"FOR y IN (DOCUMENT("c/a").n == 7 ? [1, 2, 3, 4, 5] : 42) RETURN y"#,
        rows,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, ExecutionError::RowBudgetExceeded(3)),
        "{error:?}"
    );
    let memory = ExecutionBudget {
        max_memory_bytes: Some(64),
        ..ExecutionBudget::default()
    };
    let error = on_native(
        &backend,
        r#"FOR y IN (DOCUMENT("c/a").n == 7 ? ["padding padding padding", "padding padding padding", "padding padding padding"] : 42) RETURN y"#,
        memory,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, ExecutionError::MemoryBudgetExceeded(64)),
        "{error:?}"
    );
}
