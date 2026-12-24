//! A `COLLECT` without a key makes one group of every row that reaches it, so
//! it returns one row even when none does: the count is 0, `INTO` is an empty
//! array and an aggregate is the function over an empty array. With a key
//! there is one row per key found, so no rows give none.

use std::collections::HashMap;

use cognigraph_query::{ExecutionError, InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn data() -> InMemoryDataset {
    InMemoryDataset::new()
        .with_collection("none", vec![])
        .with_collection(
            "items",
            vec![
                json!({"_key": "a", "_id": "items/a", "x": 1}),
                json!({"_key": "b", "_id": "items/b", "x": 2}),
            ],
        )
}

fn try_run(query: &str) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute(query, &data(), &HashMap::new())
}

fn run(query: &str) -> Vec<Value> {
    try_run(query).unwrap_or_else(|e| panic!("{query}: {e}"))
}

#[test]
fn counting_no_rows_is_zero_whatever_left_none() {
    for source in [
        "FOR d IN []",
        "FOR d IN none",
        "FOR d IN items FILTER d.x > 9",
        "FOR d IN items FILTER d.missing",
        "FOR a IN items FOR b IN none",
        "FOR a IN none FOR b IN items",
        "FOR a IN items FOR b IN items FILTER a.x == b.x + 9",
        "FOR d IN none LET y = d.x + 1 FILTER y > 0",
    ] {
        let query = format!("{source} COLLECT WITH COUNT INTO n RETURN n");
        assert_eq!(run(&query), [json!(0)], "{source}");
    }
}

#[test]
fn an_aggregate_over_no_rows_is_the_function_over_an_empty_array() {
    let query = "FOR d IN none COLLECT AGGREGATE s = SUM(d.x), a = AVG(d.x), \
                 lo = MIN(d.x), hi = MAX(d.x) RETURN [s, a, lo, hi]";
    let functions = run("RETURN [SUM([]), AVG([]), MIN([]), MAX([])]");
    assert_eq!(run(query), functions);
    assert_eq!(functions, [json!([0.0, null, null, null])]);
}

#[test]
fn into_is_an_empty_array_with_and_without_a_projection() {
    for into in ["g", "g = d.x", "g = { x: d.x }"] {
        let query = format!("FOR d IN none COLLECT INTO {into} WITH COUNT INTO n RETURN [g, n]");
        assert_eq!(run(&query), [json!([[], 0])], "{into}");
    }
}

#[test]
fn a_grouping_with_a_key_still_returns_no_row() {
    for clause in [
        "COLLECT k = d.x RETURN k",
        "COLLECT k = null RETURN k",
        "COLLECT k = d.x WITH COUNT INTO n RETURN n",
        "COLLECT k = d.x AGGREGATE s = SUM(d.x) INTO g RETURN s",
    ] {
        let query = format!("FOR d IN none {clause}");
        assert_eq!(run(&query), Vec::<Value>::new(), "{clause}");
    }
}

#[test]
fn rows_that_do_arrive_are_grouped_as_before() {
    assert_eq!(
        run(
            "FOR d IN items COLLECT AGGREGATE s = SUM(d.x) INTO g = d.x WITH COUNT INTO n RETURN [s, g, n]"
        ),
        [json!([3.0, [1, 2], 2])]
    );
}

#[test]
fn the_row_goes_through_sort_limit_and_distinct() {
    let head = "FOR d IN none COLLECT WITH COUNT INTO n";
    assert_eq!(
        run(&format!("{head} SORT n DESC LIMIT 5 RETURN n")),
        [json!(0)]
    );
    assert_eq!(run(&format!("{head} RETURN DISTINCT n")), [json!(0)]);
    assert_eq!(
        run(&format!("{head} LIMIT 1, 1 RETURN n")),
        Vec::<Value>::new()
    );
}

#[test]
fn each_enclosing_row_gets_its_own_count() {
    assert_eq!(
        run("FOR a IN items LET n = (FOR b IN items FILTER b.x > a.x \
             COLLECT WITH COUNT INTO n RETURN n) SORT a.x RETURN [a.x, n]"),
        [json!([1, [1]]), json!([2, [0]])]
    );
    // No enclosing row, so nothing asks for a count.
    assert_eq!(
        run("FOR a IN none LET n = (FOR b IN items COLLECT WITH COUNT INTO n RETURN n) RETURN n"),
        Vec::<Value>::new()
    );
}

#[test]
fn what_no_row_carries_is_not_evaluated() {
    // On a string the subtraction is a type error; no row holds one.
    assert_eq!(
        run("FOR d IN none COLLECT AGGREGATE s = SUM(\"a\" - 1) RETURN s"),
        [json!(0.0)]
    );
    assert!(try_run("FOR d IN items COLLECT AGGREGATE s = SUM(\"a\" - 1) RETURN s").is_err());
}

#[test]
fn analyze_reports_the_row_of_the_empty_group() {
    let report = run("EXPLAIN ANALYZE FOR d IN none COLLECT WITH COUNT INTO n RETURN n").remove(0);
    let rows = |label: &str| {
        let stages = report["stages"].as_array().unwrap();
        let stage = stages.iter().find(|s| s["stage"] == label);
        stage.unwrap_or_else(|| panic!("no stage {label}"))["rows"].clone()
    };
    assert_eq!([rows("FOR d"), rows("COLLECT"), rows("RETURN")], [0, 1, 1]);
    assert_eq!(report["stats"]["result_rows"], 1);
}
