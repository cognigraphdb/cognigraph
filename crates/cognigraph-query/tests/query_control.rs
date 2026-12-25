//! What a caller may say about a query before it runs: it sees the query as
//! parsed, before it is planned and before the store is asked.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use cognigraph_core::CogniGraphError;
use cognigraph_core::contract::NoAccessBackend;
use cognigraph_query::{
    Control, ExecutionBudget, ExecutionError, Query, QueryMode,
    parse_and_execute_backend_controlled,
};
use serde_json::{Value, json};

/// Runs `query` and returns its outcome, the collections of each query that
/// was asked about. The store is never asked.
async fn run(query: &str, allowed: bool) -> (Result<Vec<Value>, ExecutionError>, Vec<Vec<String>>) {
    let backend = NoAccessBackend::default();
    let asked = Mutex::new(Vec::new());
    let wrote = AtomicBool::new(false);
    let allow = |query: &Query| {
        let named = query.referenced_collections().into_iter().collect();
        asked.lock().unwrap().push(named);
        if allowed {
            Ok(())
        } else {
            Err(CogniGraphError::Forbidden("not this one".into()))
        }
    };
    let outcome = parse_and_execute_backend_controlled(
        query,
        &backend,
        &HashMap::new(),
        QueryMode::ReadWrite,
        ExecutionBudget::unlimited(),
        Control {
            cancellation: None,
            attempted_write: Some(&wrote),
            allow: Some(&allow),
        },
    )
    .await;
    backend.assert_unused();
    assert!(!wrote.load(Ordering::Relaxed), "{query}");
    (outcome, asked.into_inner().unwrap())
}

#[tokio::test]
async fn what_is_refused_reaches_neither_the_planner_nor_the_store() {
    for (query, collections) in [
        ("FOR d IN secret RETURN d", vec!["secret"]),
        ("EXPLAIN FOR d IN secret RETURN d", vec!["secret"]),
        ("EXPLAIN ANALYZE FOR d IN secret RETURN d", vec!["secret"]),
        ("FOR d IN secret REMOVE d._key IN secret", vec!["secret"]),
        ("INSERT {} INTO secret", vec!["secret"]),
        // Neither would pass the planner.
        ("FOR d IN secret RETURN unknown", vec!["secret"]),
        ("RETURN unknown", vec![]),
        // A bind variable that is missing.
        ("RETURN @gone", vec![]),
    ] {
        let (outcome, asked) = run(query, false).await;
        assert!(
            matches!(&outcome, Err(ExecutionError::Forbidden(why)) if why == "not this one"),
            "{query}: {outcome:?}"
        );
        assert_eq!(asked, [collections], "{query}");
    }
}

#[tokio::test]
async fn a_query_that_cannot_be_read_is_not_asked_about() {
    let (outcome, asked) = run("FOR d IN secret RETURN", false).await;
    assert!(
        matches!(outcome, Err(ExecutionError::Plan(_))),
        "{outcome:?}"
    );
    assert_eq!(asked.len(), 0);
}

#[tokio::test]
async fn what_is_allowed_runs() {
    let (outcome, asked) = run("RETURN 1 + 1", true).await;
    assert_eq!(outcome.unwrap(), [json!(2)]);
    assert_eq!(asked.len(), 1);
    let (outcome, _) = run("RETURN unknown", true).await;
    assert!(
        matches!(outcome, Err(ExecutionError::Plan(_))),
        "{outcome:?}"
    );
}
