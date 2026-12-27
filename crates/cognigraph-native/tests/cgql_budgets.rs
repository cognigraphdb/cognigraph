//! CGQL budgets cover the work a query does after its scans. Joins,
//! COLLECT and SORT draw on a row budget, built values on a memory budget,
//! and both stop a query before the oversized result exists.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    DEFAULT_MAX_INTERMEDIATE_ROWS, DEFAULT_MAX_MEMORY_BYTES, ExecutionBudget, ExecutionError,
    QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

async fn collection(backend: &NativeBackend, name: &str, docs: Vec<Value>) {
    backend
        .ensure_collection(name, CollectionType::Document)
        .await
        .unwrap();
    backend.bulk_insert(name, docs).unwrap();
}

fn numbered(count: usize) -> Vec<Value> {
    (0..count)
        .map(|n| json!({"_key": format!("k{n}"), "n": n, "g": n % 5}))
        .collect()
}

async fn run(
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

fn rows(max: u64) -> ExecutionBudget {
    ExecutionBudget {
        max_intermediate_rows: Some(max),
        ..ExecutionBudget::unlimited()
    }
}

fn memory(max: u64) -> ExecutionBudget {
    ExecutionBudget {
        max_memory_bytes: Some(max),
        ..ExecutionBudget::unlimited()
    }
}

/// Accept `total` intermediate rows exactly and refuse one fewer.
async fn row_boundary(backend: &NativeBackend, query: &str, total: u64, results: usize) {
    let accepted = run(backend, query, rows(total)).await;
    assert_eq!(
        accepted.as_ref().map(Vec::len),
        Ok(results),
        "{query} at {total}"
    );
    assert_eq!(
        run(backend, query, rows(total - 1)).await,
        Err(ExecutionError::IntermediateRowBudgetExceeded(total - 1)),
        "{query} at {}",
        total - 1
    );
}

#[test]
fn the_default_budget_bounds_rows_and_memory_and_unlimited_is_explicit() {
    let default = ExecutionBudget::default();
    assert_eq!(
        default.max_intermediate_rows,
        Some(DEFAULT_MAX_INTERMEDIATE_ROWS)
    );
    assert_eq!(default.max_memory_bytes, Some(DEFAULT_MAX_MEMORY_BYTES));
    assert_eq!(default.max_source_rows, None);
    assert_eq!(default.time_budget_ms, None);
    let unlimited = ExecutionBudget::unlimited();
    assert_eq!(unlimited.max_intermediate_rows, None);
    assert_eq!(unlimited.max_memory_bytes, None);
}

#[tokio::test]
async fn a_nested_for_is_charged_for_every_row_it_produces() {
    let backend = NativeBackend::new();
    collection(&backend, "c", numbered(300)).await;

    // 300 rows from the first FOR, 90,000 from the second.
    row_boundary(&backend, "FOR a IN c FOR b IN c RETURN 1", 90_300, 90_000).await;

    // The ticket's query. The third FOR would make 27 million rows; it is
    // refused when it is reached, before one of them is built.
    let triple = "FOR a IN c FOR b IN c FOR d IN c RETURN 1";
    assert_eq!(
        run(&backend, triple, rows(1_000_000)).await,
        Err(ExecutionError::IntermediateRowBudgetExceeded(1_000_000))
    );
    // With nothing configured the default memory budget refuses it.
    assert_eq!(
        run(&backend, triple, ExecutionBudget::default()).await,
        Err(ExecutionError::MemoryBudgetExceeded(
            DEFAULT_MAX_MEMORY_BYTES
        ))
    );
    // The row budget is one counter for the whole query, subqueries
    // included: 2 rows pass the pushed-down filter, and the subquery, which
    // does not depend on them, runs once for 300.
    row_boundary(
        &backend,
        "FOR a IN c FILTER a.n < 2 LET inner = (FOR b IN c RETURN 1) RETURN LENGTH(inner)",
        302,
        2,
    )
    .await;
    // A subquery that depends on the outer row runs once per row.
    row_boundary(
        &backend,
        "FOR a IN c FILTER a.n < 2 \
         LET inner = (FOR b IN c FILTER b.n + a.n >= 0 RETURN 1) RETURN LENGTH(inner)",
        602,
        2,
    )
    .await;
    // A row that gives a bound is paired with the documents within it: 300
    // and 299.
    row_boundary(
        &backend,
        "FOR a IN c FILTER a.n < 2 \
         LET inner = (FOR b IN c FILTER b.n >= a.n RETURN 1) RETURN LENGTH(inner)",
        601,
        2,
    )
    .await;
}

#[tokio::test]
async fn a_join_is_charged_for_the_pairs_that_match_whatever_type_its_key_has() {
    let backend = NativeBackend::new();
    let numeric = |field: &str| {
        (0..200)
            .map(|n| json!({"_key": format!("k{n}"), field: n}))
            .collect::<Vec<_>>()
    };
    let text = |field: &str| {
        (0..200)
            .map(|n| json!({"_key": format!("k{n}"), field: format!("id-{n}")}))
            .collect::<Vec<_>>()
    };
    collection(&backend, "orders", numeric("customer_id")).await;
    collection(&backend, "customers", numeric("id")).await;
    collection(&backend, "text_orders", text("customer_id")).await;
    collection(&backend, "text_customers", text("id")).await;

    // Numeric ids are served by the join index: 200 + 200 rows.
    row_boundary(
        &backend,
        "FOR o IN orders FOR c IN customers FILTER o.customer_id == c.id RETURN 1",
        400,
        200,
    )
    .await;
    // So are string ids.
    row_boundary(
        &backend,
        "FOR o IN text_orders FOR c IN text_customers FILTER o.customer_id == c.id RETURN 1",
        400,
        200,
    )
    .await;
    // A comparison the index cannot answer is the cross product, 200 + 200 x
    // 200 rows for 200 matches, and a memory cost counted before it is built.
    const COMPARED: &str =
        "FOR o IN orders FOR c IN customers FILTER (o.customer_id == c.id) == true RETURN 1";
    row_boundary(&backend, COMPARED, 40_200, 200).await;
    assert_eq!(
        run(&backend, COMPARED, memory(64 * 1024),).await,
        Err(ExecutionError::MemoryBudgetExceeded(64 * 1024))
    );
}

/// `LET v0 = seed LET v1 = f(v0 x 10) … RETURN LENGTH(v<levels>)`.
fn growth(seed: &str, levels: usize, wrap: impl Fn(&str) -> String) -> String {
    let mut query = format!("LET v0 = {seed} ");
    for level in 1..=levels {
        let previous = format!("v{}", level - 1);
        let arguments = [previous.as_str(); 10].join(", ");
        query.push_str(&format!("LET v{level} = {} ", wrap(&arguments)));
    }
    query.push_str(&format!("RETURN LENGTH(v{levels})"));
    query
}

#[tokio::test]
async fn values_that_multiply_stop_at_the_memory_budget() {
    let backend = NativeBackend::new();
    let megabyte = 1 << 20;
    let concat = |arguments: &str| format!("CONCAT({arguments})");
    let array = |arguments: &str| format!("[{arguments}]");

    // Three levels make a 10,000-byte string; well inside one megabyte.
    assert_eq!(
        run(
            &backend,
            &growth("\"0123456789\"", 3, concat),
            memory(megabyte)
        )
        .await,
        Ok(vec![json!(10_000)])
    );
    // The ticket's query: thirteen levels ask for 10^14 bytes.
    let bomb = growth("\"0123456789\"", 13, concat);
    assert!(bomb.len() < 1_000, "{}", bomb.len());
    assert_eq!(
        run(&backend, &bomb, memory(megabyte)).await,
        Err(ExecutionError::MemoryBudgetExceeded(megabyte))
    );
    // Arrays multiply the same way without calling a function.
    assert_eq!(
        run(&backend, &growth("[1, 2, 3]", 2, array), memory(megabyte)).await,
        Ok(vec![json!(10)])
    );
    assert_eq!(
        run(&backend, &growth("[1, 2, 3]", 12, array), memory(megabyte)).await,
        Err(ExecutionError::MemoryBudgetExceeded(megabyte))
    );
    // A replacement turns every match into a copy of a large text: 1,000
    // matches of a 10,000-byte replacement. It stops before that string
    // exists, and succeeds when the budget has room for it.
    let replace = format!(
        "{} LET out = REGEX_REPLACE(v3, \"0\", v3) RETURN LENGTH(out)",
        growth("\"0123456789\"", 3, concat)
            .rsplit_once("RETURN")
            .unwrap()
            .0
    );
    assert_eq!(
        run(&backend, &replace, memory(megabyte)).await,
        Err(ExecutionError::MemoryBudgetExceeded(megabyte))
    );
    assert_eq!(
        run(&backend, &replace, memory(64 * megabyte)).await,
        Ok(vec![json!(10_009_000)])
    );
    // A string literal repeated per row is counted as well.
    let literal = format!(
        "FOR i IN [1, 2, 3, 4, 5, 6, 7, 8] RETURN \"{}\"",
        "x".repeat(200_000)
    );
    assert_eq!(
        run(&backend, &literal, memory(megabyte)).await,
        Err(ExecutionError::MemoryBudgetExceeded(megabyte))
    );
    // Without a budget the small cases still run.
    assert_eq!(
        run(&backend, &literal, ExecutionBudget::unlimited())
            .await
            .map(|rows| rows.len()),
        Ok(8)
    );
}

#[tokio::test]
async fn collect_and_sort_read_their_rows_against_the_budget() {
    let backend = NativeBackend::new();
    collection(&backend, "c", numbered(500)).await;

    // 500 rows from FOR and 500 read by SORT.
    row_boundary(&backend, "FOR d IN c SORT d.n DESC RETURN d.n", 1_000, 500).await;
    // 500 from FOR, 500 read by COLLECT, and its 5 groups read by SORT.
    row_boundary(
        &backend,
        "FOR d IN c COLLECT g = d.g WITH COUNT INTO n SORT g RETURN [g, n]",
        1_005,
        5,
    )
    .await;
    // A query with neither pays for its FOR only, and a filter the scan
    // applies itself leaves just the rows that passed.
    row_boundary(&backend, "FOR d IN c RETURN d.n", 500, 500).await;
    row_boundary(&backend, "FOR d IN c FILTER d.n < 3 RETURN d.n", 3, 3).await;

    // What a group keeps is memory: 500 captured documents.
    let captured = "FOR d IN c COLLECT g = d.g INTO members = d RETURN LENGTH(members)";
    assert_eq!(
        run(&backend, captured, memory(16 * 1024)).await,
        Err(ExecutionError::MemoryBudgetExceeded(16 * 1024))
    );
    assert_eq!(
        run(&backend, captured, memory(16 << 20)).await,
        Ok(vec![json!(100); 5])
    );
}

#[tokio::test]
async fn a_subquery_returns_the_memory_of_the_rows_it_built() {
    let backend = NativeBackend::new();
    collection(&backend, "outer", numbered(60)).await;
    collection(&backend, "inner", numbered(200)).await;
    // A range condition cannot use the join index, so every run copies all
    // 200 inner documents. The copies are gone when the run returns: sixty
    // runs fit a budget that two runs' worth of rows would overflow.
    let query = "FOR o IN outer \
                 LET later = (FOR i IN inner FILTER i.n > o.n RETURN i.n) \
                 RETURN LENGTH(later)";
    let one_megabyte = run(&backend, query, memory(1 << 20)).await.unwrap();
    assert_eq!(one_megabyte.len(), 60);
    assert_eq!(one_megabyte[0], json!(199));
    // The budget still applies inside each run.
    assert_eq!(
        run(&backend, query, memory(32 * 1024)).await,
        Err(ExecutionError::MemoryBudgetExceeded(32 * 1024))
    );
}

#[tokio::test]
async fn a_time_budget_ends_a_join_while_it_is_being_built() {
    let backend = NativeBackend::new();
    collection(&backend, "c", numbered(2_000)).await;
    // Four million joined rows take seconds to build. The deadline is read
    // inside the join, so the query ends close to its 50 ms.
    let started = Instant::now();
    let result = run(
        &backend,
        "FOR a IN c FOR b IN c RETURN 1",
        ExecutionBudget {
            time_budget_ms: Some(50),
            ..ExecutionBudget::unlimited()
        },
    )
    .await;
    assert_eq!(result, Err(ExecutionError::TimeBudgetExceeded));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// The smallest memory budget, to the kilobyte, under which `query` passes.
async fn smallest_passing_budget(backend: &NativeBackend, query: &str) -> u64 {
    let (mut refused, mut accepted) = (0u64, 1u64 << 32);
    assert!(run(backend, query, memory(accepted)).await.is_ok());
    while accepted - refused > 1_024 {
        let middle = refused + (accepted - refused) / 2;
        if run(backend, query, memory(middle)).await.is_ok() {
            accepted = middle;
        } else {
            refused = middle;
        }
    }
    accepted
}

#[tokio::test]
async fn a_round_repeated_for_document_lookups_is_not_charged_twice() {
    let backend = NativeBackend::new();
    let padding = "p".repeat(4_096);
    collection(
        &backend,
        "refs",
        (0..300)
            .map(|n| json!({"_key": format!("r{n}"), "target": format!("c/k{n}"), "pad": padding}))
            .collect(),
    )
    .await;
    collection(&backend, "c", numbered(300)).await;

    // DOCUMENT() is answered by fetching what a first round asked for and
    // running that part of the plan again. The first round's values are
    // dropped, so they must not stay on the budget.
    let plain = "FOR r IN refs LET big = CONCAT(r.pad, r.pad) RETURN LENGTH(big)";
    let looked_up = "FOR r IN refs \
                     LET d = DOCUMENT(r.target) \
                     LET big = CONCAT(r.pad, r.pad, d._key) \
                     RETURN LENGTH(big)";
    assert_eq!(
        run(&backend, looked_up, ExecutionBudget::unlimited())
            .await
            .unwrap()
            .len(),
        300
    );
    // The same lookups and the same scanned fields without `big`. A head
    // that reads the backend borrows the scanned documents for every round,
    // so its rows hold charged copies of them; the looked-up documents are
    // charged too.
    let lookups_only = "FOR r IN refs \
                        LET d = DOCUMENT(r.target) \
                        LET small = CONCAT(r._key, d._key) \
                        RETURN LENGTH(r.pad) + LENGTH(small)";
    let once = smallest_passing_budget(&backend, plain).await;
    let lookups = smallest_passing_budget(&backend, lookups_only).await;
    let repeated = smallest_passing_budget(&backend, looked_up).await;
    assert!(once > 2_000_000, "{once}");
    // `big` is 8,192 bytes on each of 300 rows. It is charged once over the
    // same lookups; a second charge for it would add as much again.
    let big = 300 * 2 * 4_096;
    assert!(repeated > lookups + big / 2, "{repeated} against {lookups}");
    assert!(
        repeated < lookups + big + big / 3,
        "{repeated} against {lookups} + {big}"
    );
}

fn semi_join_data(roles: usize, users: usize) -> (Vec<Value>, Vec<Value>) {
    let role_docs = (0..roles)
        .map(|n| json!({"_key": format!("role-{n:06}-of-the-catalogue"), "active": n % 2 == 0}))
        .collect();
    let user_docs = (0..users)
        .map(|n| {
            json!({"_key": format!("u{n}"), "name": format!("user {n}"),
                   "role": format!("role-{:06}-of-the-catalogue", n % roles)})
        })
        .collect();
    (role_docs, user_docs)
}

const SEMI_JOIN: &str = "LET allowed = (FOR r IN roles FILTER r.active == true RETURN r._key) \
                         FOR u IN users FILTER u.role IN allowed RETURN u.name";

#[tokio::test]
async fn a_query_level_let_is_held_once_not_once_per_row() {
    let budgets = {
        let mut out = Vec::new();
        for users in [200, 800] {
            let backend = NativeBackend::new();
            let (roles, people) = semi_join_data(1_000, users);
            collection(&backend, "roles", roles).await;
            collection(&backend, "users", people).await;
            out.push(smallest_passing_budget(&backend, SEMI_JOIN).await);
        }
        out
    };
    // The list of 500 role keys weighs about 37 KB. Copied into every row,
    // 600 more rows would need about 22 MB more; held once, the extra rows
    // cost what the rows themselves weigh.
    let per_extra_row = (budgets[1] - budgets[0]) / 600;
    assert!(
        per_extra_row < 4_096,
        "{per_extra_row} bytes per extra row ({budgets:?})"
    );
}

#[tokio::test]
async fn a_semi_join_whose_result_fits_runs_within_the_default_budget() {
    let backend = NativeBackend::new();
    let (roles, people) = semi_join_data(10_000, 6_000);
    collection(&backend, "roles", roles).await;
    collection(&backend, "users", people).await;
    let names = run(&backend, SEMI_JOIN, ExecutionBudget::default())
        .await
        .unwrap();
    assert_eq!(names.len(), 3_000);
}

#[tokio::test]
async fn an_aggregate_only_collect_keeps_one_running_value_per_group() {
    // The same scan without the COLLECT is the baseline, so what the
    // documents themselves weigh cancels out. Each aggregate input is a
    // string-free number; kept per row it would cost 32 bytes per row and
    // aggregate.
    const COLLECT: &str = "FOR d IN c COLLECT g = d.g \
        AGGREGATE s = SUM(d.n), a = AVG(d.n), lo = MIN(d.n), hi = MAX(d.n) \
        RETURN [g, s, a, lo, hi]";
    const BASELINE: &str = "FOR d IN c FILTER d.n + d.g < 0 RETURN 1";
    let mut excess = Vec::new();
    for count in [2_000, 20_000] {
        let backend = NativeBackend::new();
        collection(&backend, "c", numbered(count)).await;
        let grouped = smallest_passing_budget(&backend, COLLECT).await;
        let baseline = smallest_passing_budget(&backend, BASELINE).await;
        excess.push(grouped.saturating_sub(baseline));
    }
    // 18,000 more rows: four inputs each kept per row would be 2.3 MB more.
    assert!(
        excess[1] < excess[0] + 64 * 1024,
        "COLLECT beyond the scan grows with the rows: {excess:?}"
    );
}

#[tokio::test]
async fn a_join_holds_the_outer_document_once_not_once_per_inner_row() {
    // Forty outer documents, each joined to a hundred inner rows, through
    // the three ways a FOR expands an outer row: the cross product, the
    // join index, and an array the outer row holds. Each query reads the
    // padding, so the scan cannot leave it out of the outer rows.
    const OUTER: usize = 40;
    const INNER: usize = 100;
    let queries = [
        "FOR a IN outer FOR b IN inner RETURN LENGTH(a.pad)",
        "FOR a IN outer FOR b IN inner FILTER b.k == a.k RETURN LENGTH(a.pad)",
        "FOR a IN outer FOR x IN a.items RETURN LENGTH(a.pad) + x",
    ];
    let mut budgets = Vec::new();
    for pad in [0usize, 4_096] {
        let backend = NativeBackend::new();
        let padding = "p".repeat(pad);
        let items: Vec<usize> = (0..INNER).collect();
        collection(
            &backend,
            "outer",
            (0..OUTER)
                .map(|n| json!({"_key": format!("a{n}"), "k": "same", "pad": padding, "items": items}))
                .collect(),
        )
        .await;
        collection(
            &backend,
            "inner",
            (0..INNER)
                .map(|n| json!({"_key": format!("b{n}"), "k": "same"}))
                .collect(),
        )
        .await;
        let mut row = Vec::new();
        for query in queries {
            let result = run(&backend, query, ExecutionBudget::unlimited())
                .await
                .unwrap();
            assert_eq!(result.len(), OUTER * INNER, "{query}");
            row.push(smallest_passing_budget(&backend, query).await);
        }
        budgets.push(row);
    }
    // The padding is charged once per outer document where it is fetched.
    // Copied into every joined row it would cost OUTER x INNER x 4 KB, about
    // 16 MB; held once, the joins cost about OUTER x 4 KB more, plus the
    // kilobyte the budget search rounds to.
    for (i, query) in queries.iter().enumerate() {
        let extra = budgets[1][i].saturating_sub(budgets[0][i]);
        assert!(
            extra < 3 * (OUTER as u64) * 4_096 + 2 * 1_024,
            "{query}: {extra} bytes more for padded outer documents ({budgets:?})"
        );
    }
}

#[tokio::test]
async fn a_join_holds_each_inner_document_once_not_once_per_outer_row() {
    // Forty outer rows, each joined to a hundred padded inner documents,
    // through the ways an inner FOR binds a document it did not move: the
    // cross product, the join index on a string and on a number, and a
    // traversal materialized before the run. Each query reads the padding, so
    // the scan cannot leave it out of the inner rows.
    const OUTER: usize = 40;
    const INNER: usize = 100;
    let queries = [
        "FOR a IN outer FOR b IN inner RETURN LENGTH(b.pad)",
        "FOR a IN outer FOR b IN inner FILTER b.k == a.k RETURN LENGTH(b.pad)",
        "FOR a IN outer FOR b IN inner FILTER b.n == a.n RETURN LENGTH(b.pad)",
        r#"FOR a IN outer FOR v IN 1..1 OUTBOUND "hubs/h" links RETURN LENGTH(v.pad)"#,
    ];
    let mut budgets = Vec::new();
    for pad in [0usize, 4_096] {
        let backend = NativeBackend::new();
        let padding = "p".repeat(pad);
        collection(
            &backend,
            "outer",
            (0..OUTER)
                .map(|n| json!({"_key": format!("a{n}"), "k": "same", "n": 1}))
                .collect(),
        )
        .await;
        collection(
            &backend,
            "inner",
            (0..INNER)
                .map(|n| json!({"_key": format!("b{n}"), "k": "same", "n": 1, "pad": padding}))
                .collect(),
        )
        .await;
        collection(&backend, "hubs", vec![json!({"_key": "h"})]).await;
        backend
            .ensure_collection("links", CollectionType::Edge)
            .await
            .unwrap();
        backend
            .bulk_insert(
                "links",
                (0..INNER)
                    .map(|n| json!({"_key": format!("l{n}"), "_from": "hubs/h", "_to": format!("inner/b{n}")}))
                    .collect(),
            )
            .unwrap();
        let mut row = Vec::new();
        for query in queries {
            let result = run(&backend, query, ExecutionBudget::unlimited())
                .await
                .unwrap();
            assert_eq!(result.len(), OUTER * INNER, "{query}");
            assert!(result.iter().all(|length| length == &json!(pad)), "{query}");
            row.push(smallest_passing_budget(&backend, query).await);
        }
        budgets.push(row);
    }
    // The padding is charged once per inner document where it is fetched.
    // Copied into every joined row it would cost OUTER x INNER x 4 KB, about
    // 16 MB; held once, the joins cost about INNER x 4 KB more, plus the
    // kilobyte the budget search rounds to.
    for (i, query) in queries.iter().enumerate() {
        let extra = budgets[1][i].saturating_sub(budgets[0][i]);
        assert!(
            extra < 3 * (INNER as u64) * 4_096 + 2 * 1_024,
            "{query}: {extra} bytes more for padded inner documents ({budgets:?})"
        );
    }
}
