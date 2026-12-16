//! An uncorrelated traversal keeps, for each path it finds, only the
//! variables the query can read: the vertex always, the edge and the path
//! only when the query names them. A path it does not name is neither built
//! nor counted against the query's memory budget, as a correlated traversal
//! already skips it; the answers are the same either way.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

/// Vertices on the chain; the traversal walks all of it.
const DEPTH: usize = 8;
/// Text in each vertex, so a path (every vertex on it) outweighs the rest.
const TEXT: usize = 2048;
/// Room for the vertices and edges the walk keeps, not for its paths: the
/// vertices weigh about 8 × 2 KiB, the paths about 44 × 2 KiB.
const BUDGET: u64 = 48 * 1024;

/// `n/0 -> n/1 -> … -> n/8` through `links`.
async fn chain() -> NativeBackend {
    let backend = NativeBackend::new();
    backend
        .ensure_collection("n", CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection("links", CollectionType::Edge)
        .await
        .unwrap();
    for i in 0..=DEPTH {
        backend
            .create_document(
                "n",
                json!({"_key": i.to_string(), "text": "t".repeat(TEXT)}),
            )
            .await
            .unwrap();
    }
    for i in 0..DEPTH {
        backend
            .create_edge(
                "links",
                json!({"_key": format!("l{i}"), "_from": format!("n/{i}"), "_to": format!("n/{}", i + 1)}),
            )
            .await
            .unwrap();
    }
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

fn keys() -> Vec<Value> {
    (1..=DEPTH).map(|i| json!(i.to_string())).collect()
}

#[tokio::test]
async fn a_traversal_that_names_no_path_keeps_none() {
    let backend = chain().await;
    for query in [
        r#"FOR v IN 1..8 OUTBOUND "n/0" links RETURN v._key"#,
        r#"FOR v, e IN 1..8 OUTBOUND "n/0" links RETURN v._key"#,
    ] {
        assert_eq!(
            run(&backend, query, Some(BUDGET)).await,
            Ok(keys()),
            "{query}"
        );
    }
}

#[tokio::test]
async fn a_named_path_is_kept_and_counted() {
    let backend = chain().await;
    // The control: naming the path keeps every vertex on every path, which
    // the same budget does not hold.
    let named = r#"FOR v, e, p IN 1..8 OUTBOUND "n/0" links RETURN v._key"#;
    assert_eq!(
        run(&backend, named, Some(BUDGET)).await,
        Err(ExecutionError::MemoryBudgetExceeded(BUDGET))
    );
    assert_eq!(run(&backend, named, None).await, Ok(keys()));
    let lengths = run(
        &backend,
        r#"FOR v, e, p IN 1..8 OUTBOUND "n/0" links RETURN [LENGTH(p.vertices), LENGTH(p.edges), e._key]"#,
        None,
    )
    .await
    .unwrap();
    let expected: Vec<Value> = (1..=DEPTH)
        .map(|i| json!([i + 1, i, format!("l{}", i - 1)]))
        .collect();
    assert_eq!(lengths, expected);
}

#[tokio::test]
async fn an_unnamed_edge_is_not_kept_either() {
    let backend = chain().await;
    // Edges are small; give each a large field so an unnamed edge would
    // overflow the budget if it were kept.
    for i in 0..DEPTH {
        backend
            .update_document(
                "links",
                &format!("l{i}"),
                json!({"text": "t".repeat(TEXT * 4)}),
            )
            .await
            .unwrap();
    }
    let unnamed = r#"FOR v IN 1..8 OUTBOUND "n/0" links RETURN v._key"#;
    assert_eq!(run(&backend, unnamed, Some(BUDGET)).await, Ok(keys()));
    let named = r#"FOR v, e IN 1..8 OUTBOUND "n/0" links RETURN v._key"#;
    assert_eq!(
        run(&backend, named, Some(BUDGET)).await,
        Err(ExecutionError::MemoryBudgetExceeded(BUDGET))
    );
}
