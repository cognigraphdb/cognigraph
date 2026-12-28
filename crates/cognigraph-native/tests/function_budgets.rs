//! A function whose result can be far larger than its arguments stops before
//! that result exists, and the numbers a statistic keeps for a group are
//! counted for as long as it keeps them.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

const MIB: u64 = 1 << 20;
/// Where no budget applies a single result still may not be larger.
const UNBUDGETED: u64 = 1 << 30;

async fn run(
    backend: &NativeBackend,
    query: &str,
    max_memory_bytes: Option<u64>,
) -> Result<Vec<Value>, ExecutionError> {
    run_with(backend, query, HashMap::new(), max_memory_bytes).await
}

async fn run_with(
    backend: &NativeBackend,
    query: &str,
    binds: HashMap<String, Value>,
    max_memory_bytes: Option<u64>,
) -> Result<Vec<Value>, ExecutionError> {
    let budget = ExecutionBudget {
        max_memory_bytes,
        ..ExecutionBudget::unlimited()
    };
    let mode = QueryMode::ReadOnly;
    parse_and_execute_backend_with_options(query, backend, &binds, mode, budget).await
}

#[tokio::test]
async fn a_result_larger_than_the_budget_is_never_made() {
    let backend = NativeBackend::new();
    // The first would take 640 MB, and there is no room for the others in any
    // process.
    for list in [
        "RANGE(1, 20000000)",
        "RANGE(1, 1e18, 1)",
        "RANGE(0, 1, 1e-300)",
        "RANGE(-9223372036854775808, 18446744073709551615)",
    ] {
        for query in [
            format!("RETURN LENGTH({list})"),
            format!("FOR i IN {list} LIMIT 1 RETURN i"),
            format!("LET xs = {list} RETURN 1"),
        ] {
            assert_eq!(
                run(&backend, &query, Some(MIB)).await,
                Err(ExecutionError::MemoryBudgetExceeded(MIB)),
                "{query}"
            );
        }
    }
    // A text of 10,000 characters between so many numbers.
    let joined = |numbers: u64| {
        format!(
            "LET s = CONCAT_SEPARATOR(\"0123456789\", RANGE(1, 1000)) \
             RETURN LENGTH(CONCAT_SEPARATOR(s, RANGE(1, {numbers})))"
        )
    };
    // 999 separators of ten, and the numbers from 1 to 1000.
    let separator = 9_990 + 2_893;
    let ten = json!(9 * separator + 11);
    assert_eq!(run(&backend, &joined(10), Some(MIB)).await, Ok(vec![ten]));
    assert_eq!(
        run(&backend, &joined(100), Some(MIB)).await,
        Err(ExecutionError::MemoryBudgetExceeded(MIB))
    );
    // Without a budget: one number and a few bytes more than there may be.
    for query in ["RETURN LENGTH(RANGE(1, 33554433))", &joined(83_400)] {
        assert_eq!(
            run(&backend, query, None).await,
            Err(ExecutionError::MemoryBudgetExceeded(UNBUDGETED)),
            "{query}"
        );
    }
}

#[tokio::test]
async fn a_list_that_fits_is_counted_like_any_other() {
    let backend = NativeBackend::new();
    // 32 bytes a number: 30,000 of them fit in a megabyte, and not twice.
    let one = "RETURN LENGTH(RANGE(1, 30000))";
    assert_eq!(run(&backend, one, Some(MIB)).await, Ok(vec![json!(30_000)]));
    let two = "RETURN LENGTH(RANGE(1, 30000)) + LENGTH(RANGE(1, 30000))";
    assert_eq!(
        run(&backend, two, Some(MIB)).await,
        Err(ExecutionError::MemoryBudgetExceeded(MIB))
    );
    assert_eq!(
        run(&backend, two, Some(2 * MIB)).await,
        Ok(vec![json!(60_000)])
    );
}

#[tokio::test]
async fn a_text_split_into_too_many_is_never_split() {
    let backend = NativeBackend::new();
    let split = async |separators: u64, budget| {
        let binds = HashMap::from([("s".into(), json!("a".repeat(separators as usize)))]);
        run_with(&backend, "RETURN LENGTH(SPLIT(@s, \"a\"))", binds, budget).await
    };
    // 48 bytes for each empty text of the list, and there is one more of them
    // than there are separators.
    let most = UNBUDGETED / 48;
    assert_eq!(
        split(most, None).await,
        Err(ExecutionError::MemoryBudgetExceeded(UNBUDGETED))
    );
    assert_eq!(
        split(MIB / 48, Some(MIB)).await,
        Err(ExecutionError::MemoryBudgetExceeded(MIB))
    );
    // One that fits is counted once.
    assert_eq!(split(20_000, Some(MIB)).await, Ok(vec![json!(20_001)]));
}

/// The smallest memory budget, to the kilobyte, under which `query` passes.
async fn smallest(backend: &NativeBackend, query: &str) -> u64 {
    let (mut refused, mut accepted) = (0, 1 << 32);
    assert!(run(backend, query, Some(accepted)).await.is_ok());
    while accepted - refused > 1_024 {
        let middle = refused + (accepted - refused) / 2;
        match run(backend, query, Some(middle)).await {
            Ok(_) => accepted = middle,
            Err(_) => refused = middle,
        }
    }
    accepted
}

#[tokio::test]
async fn a_median_is_charged_for_its_numbers_until_it_is_known() {
    let backend = NativeBackend::new();
    let docs = (0..1_000)
        .map(|n| json!({"_key": format!("k{n}"), "n": n, "g": n % 5, "t": "x"}))
        .collect();
    let kind = CollectionType::Document;
    backend.ensure_collection("c", kind).await.unwrap();
    backend.bulk_insert("c", docs).unwrap();
    let grouped =
        |aggregate: &str| format!("FOR d IN c COLLECT g = d.g AGGREGATE a = {aggregate} RETURN a");
    // A sum and a variance keep a few numbers for a group, a median all.
    let sum = smallest(&backend, &grouped("SUM(d.n)")).await;
    let variance = smallest(&backend, &grouped("STDDEV(d.n)")).await;
    assert!(variance.abs_diff(sum) <= 1_024, "{variance} {sum}");
    for aggregate in ["MEDIAN(d.n)", "PERCENTILE(d.n, 95)"] {
        let more = smallest(&backend, &grouped(aggregate)).await - sum;
        assert!(more.abs_diff(1_000 * 32) <= 1_024, "{aggregate}: {more}");
    }
    // What it does not keep costs nothing: no numbers, and no such share.
    for (aggregate, like) in [
        ("MEDIAN(d.t)", "SUM(d.t)"),
        ("PERCENTILE(d.n, 101)", "SUM(d.n)"),
    ] {
        let nothing = smallest(&backend, &grouped(aggregate)).await;
        let wanted = smallest(&backend, &grouped(like)).await;
        assert!(
            nothing.abs_diff(wanted) <= 1_024,
            "{aggregate}: {nothing} {wanted}"
        );
    }
    // They are given back with the group: a longer list made after it needs as
    // much as it does after a sum.
    let then = |aggregate: &str| {
        format!(
            "FOR d IN c COLLECT AGGREGATE a = {aggregate} \
             LET xs = RANGE(1, 20000) RETURN [a, LENGTH(xs)]"
        )
    };
    let after_sum = smallest(&backend, &then("SUM(d.n)")).await;
    let after_median = smallest(&backend, &then("MEDIAN(d.n)")).await;
    assert!(after_sum >= 20_000 * 32, "{after_sum}");
    assert!(
        after_median.abs_diff(after_sum) <= 1_024,
        "{after_median} {after_sum}"
    );
}
