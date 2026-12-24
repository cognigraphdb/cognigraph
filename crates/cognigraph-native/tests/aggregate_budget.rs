//! What `COLLECT … AGGREGATE` keeps for a group is counted against the
//! memory budget. `MIN` and `MAX` keep one of the values they read, which may
//! be a long string, so it is counted at the largest a group has held:
//! replacing it does not count it again.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

const GROUPS: usize = 40;
const LENGTH: usize = 10_000;

/// Each group holds three long strings, in ascending order: `MAX` replaces
/// what it keeps at every row, `MIN` never does.
async fn backend() -> NativeBackend {
    let backend = NativeBackend::new();
    backend
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    let docs = (0..GROUPS)
        .flat_map(|g| {
            ["a", "b", "c"].map(|letter| {
                json!({"_key": format!("k{g:02}{letter}"), "g": g, "x": letter.repeat(LENGTH)})
            })
        })
        .collect();
    backend.bulk_insert("c", docs).unwrap();
    backend
}

async fn run(backend: &NativeBackend, query: &str, max: u64) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadOnly,
        ExecutionBudget {
            max_memory_bytes: Some(max),
            ..ExecutionBudget::unlimited()
        },
    )
    .await
}

/// The smallest budget, to the kilobyte, under which `query` passes.
async fn needed(backend: &NativeBackend, query: &str) -> u64 {
    let (mut refused, mut accepted) = (0u64, 1u64 << 30);
    assert!(run(backend, query, accepted).await.is_ok(), "{query}");
    while accepted - refused > 1_024 {
        let middle = refused + (accepted - refused) / 2;
        if run(backend, query, middle).await.is_ok() {
            accepted = middle;
        } else {
            refused = middle;
        }
    }
    accepted
}

#[tokio::test]
async fn a_kept_string_is_counted_once_per_group_at_its_largest() {
    let backend = backend().await;
    let grouped = |aggregate: &str| {
        format!("FOR d IN c COLLECT g = d.g AGGREGATE m = {aggregate} RETURN LENGTH(m)")
    };
    // The same rows and groups with nothing long to keep.
    let base = needed(&backend, &grouped("MAX(LENGTH(d.x))")).await;
    let held = (GROUPS * LENGTH) as u64;
    for function in ["MIN", "MAX"] {
        let query = grouped(&format!("{function}(d.x)"));
        let extra = needed(&backend, &query).await.saturating_sub(base);
        assert!(
            extra >= held && extra < held + held / 2,
            "{function}: {extra} bytes for {held} held"
        );
    }
}

/// A grouping without a key keeps one group even when no row reaches it, and
/// its aggregates are counted as those of any other group.
#[tokio::test]
async fn the_group_of_no_rows_is_counted() {
    let backend = backend().await;
    let grouped = |aggregates: usize| {
        let list: Vec<String> = (0..aggregates).map(|i| format!("a{i} = SUM(d)")).collect();
        format!("FOR d IN [] COLLECT AGGREGATE {} RETURN 1", list.join(", "))
    };
    let (few, many) = (
        needed(&backend, &grouped(1)).await,
        needed(&backend, &grouped(400)).await,
    );
    assert!(many >= few + 399 * 40, "{few} {many}");
}
