//! The documents `DOCUMENT()` fetches are kept for every later pass of the
//! query, so each distinct document counts against the memory budget once,
//! when it arrives, before it is kept. Asking for the same id again costs
//! nothing more to keep; each call still counts the copy it reads while its
//! expression is evaluated, as before. This holds for a lookup in the head
//! of the plan, in its deferred tail and under `EXPLAIN ANALYZE`.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

/// Room for one 4 KiB document, kept, and the copy one `DOCUMENT()` call
/// makes of it, but not for two such documents.
const BUDGET: u64 = 12 * 1024;
const DISTINCT: &str = r#"["m/1", "m/2", "m/3", "m/4"]"#;
const REPEATED: &str = r#"["m/1", "m/1", "m/1", "m/1"]"#;

/// Four documents with `n = 1` and 4 KiB of text each.
async fn store() -> NativeBackend {
    let backend = NativeBackend::new();
    backend
        .ensure_collection("m", CollectionType::Document)
        .await
        .unwrap();
    backend
        .bulk_insert(
            "m",
            (1..=4)
                .map(|k| json!({"_key": k.to_string(), "n": 1, "text": "t".repeat(4096)}))
                .collect(),
        )
        .unwrap();
    backend
}

async fn run(
    backend: &NativeBackend,
    query: &str,
    max_memory_bytes: Option<u64>,
) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadOnly,
        ExecutionBudget {
            max_memory_bytes,
            ..ExecutionBudget::unlimited()
        },
    )
    .await
}

/// The statements under test, for a list of ids: a lookup in the
/// projection, in a filter (the head), in a LET deferred past SORT and
/// LIMIT, and under EXPLAIN ANALYZE.
fn statements(ids: &str) -> [String; 4] {
    [
        format!("FOR id IN {ids} RETURN DOCUMENT(id).n"),
        format!("FOR id IN {ids} FILTER DOCUMENT(id).n == 1 RETURN 1"),
        format!("FOR id IN {ids} LET n = DOCUMENT(id).n SORT id LIMIT 4 RETURN n"),
        format!("EXPLAIN ANALYZE FOR id IN {ids} RETURN DOCUMENT(id).n"),
    ]
}

#[tokio::test]
async fn distinct_documents_past_the_budget_are_refused() {
    let backend = store().await;
    // The control: returning the scanned documents is refused.
    assert_eq!(
        run(&backend, "FOR d IN m RETURN d", Some(BUDGET)).await,
        Err(ExecutionError::MemoryBudgetExceeded(BUDGET))
    );
    for query in statements(DISTINCT) {
        assert_eq!(
            run(&backend, &query, Some(BUDGET)).await,
            Err(ExecutionError::MemoryBudgetExceeded(BUDGET)),
            "{query}"
        );
        // The 8 KiB of the original report is refused as well.
        assert_eq!(
            run(&backend, &query, Some(8192)).await,
            Err(ExecutionError::MemoryBudgetExceeded(8192)),
            "{query}"
        );
        // Without a budget the same statement answers.
        assert!(run(&backend, &query, None).await.is_ok(), "{query}");
    }
}

#[tokio::test]
async fn a_repeated_id_is_kept_and_counted_once() {
    let backend = store().await;
    for query in statements(REPEATED) {
        let answer = run(&backend, &query, Some(BUDGET)).await;
        assert!(answer.is_ok(), "{query}: {answer:?}");
    }
    assert_eq!(
        run(&backend, &statements(REPEATED)[0], Some(BUDGET)).await,
        Ok(vec![json!(1), json!(1), json!(1), json!(1)])
    );
    // One distinct document fits as well; two do not.
    assert!(
        run(
            &backend,
            r#"FOR id IN ["m/1", "m/1"] RETURN DOCUMENT(id).n"#,
            Some(BUDGET)
        )
        .await
        .is_ok()
    );
    assert_eq!(
        run(
            &backend,
            r#"FOR id IN ["m/1", "m/2"] RETURN DOCUMENT(id).n"#,
            Some(BUDGET)
        )
        .await,
        Err(ExecutionError::MemoryBudgetExceeded(BUDGET))
    );
}

#[tokio::test]
async fn documents_fetched_in_earlier_rounds_stay_counted() {
    let backend = store().await;
    // `m/1` is fetched in one round, `m/2` (named by `m/1`) in the next, and
    // the last round reads both: the first stays counted while the second
    // arrives, in the head of the plan and in its deferred tail.
    let chained = r#"DOCUMENT(CONCAT("m/", DOCUMENT(id).n + 1)).n"#;
    for query in [
        format!(r#"FOR id IN ["m/1"] FILTER {chained} == 1 RETURN 1"#),
        format!(r#"FOR id IN ["m/1"] RETURN {chained}"#),
    ] {
        assert_eq!(
            run(&backend, &query, Some(BUDGET)).await,
            Err(ExecutionError::MemoryBudgetExceeded(BUDGET)),
            "{query}"
        );
        assert_eq!(
            run(&backend, &query, None).await,
            Ok(vec![json!(1)]),
            "{query}"
        );
    }
}

#[tokio::test]
async fn the_excess_is_reported_before_more_lookups_go_out() {
    let backend = store().await;
    backend
        .ensure_collection("w", CollectionType::Document)
        .await
        .unwrap();
    backend
        .bulk_insert(
            "w",
            (1..=20)
                .map(|k| json!({"_key": k.to_string(), "n": 1, "text": "t".repeat(4096)}))
                .collect(),
        )
        .unwrap();
    // Twenty 4 KiB documents. Each id counts one source row, and so does
    // each lookup; eight lookups go out at a time. The third document over
    // the budget ends the round before the eleventh lookup would pass the
    // cap of thirty rows.
    let ids: Vec<String> = (1..=20).map(|k| format!("\"w/{k}\"")).collect();
    let query = format!("FOR id IN [{}] RETURN DOCUMENT(id).n", ids.join(", "));
    let budget = ExecutionBudget {
        max_source_rows: Some(30),
        max_memory_bytes: Some(BUDGET),
        ..ExecutionBudget::unlimited()
    };
    let answer = parse_and_execute_backend_with_options(
        &query,
        &backend,
        &HashMap::new(),
        QueryMode::ReadOnly,
        budget,
    )
    .await;
    assert_eq!(answer, Err(ExecutionError::MemoryBudgetExceeded(BUDGET)));
}
