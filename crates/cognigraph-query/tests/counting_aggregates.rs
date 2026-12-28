//! `COUNT`, `COUNT_DISTINCT` and `UNIQUE` in `AGGREGATE`. Each is an array
//! function over the group's values, nulls included: `LENGTH(xs)`,
//! `LENGTH(UNIQUE(xs))` and `UNIQUE(xs)`.

use std::collections::HashMap;

use cognigraph_query::{ExecutionError, InMemoryDataset, parse_and_execute, parse_and_plan};
use serde_json::{Value, json};

fn over(values: Vec<Value>, query: &str) -> Value {
    let rows = values
        .into_iter()
        .enumerate()
        .map(|(i, x)| json!({"i": i, "x": x}))
        .collect();
    let data = InMemoryDataset::new().with_collection("c", rows);
    let rows = parse_and_execute(query, &data, &HashMap::new());
    Value::Array(rows.unwrap_or_else(|e| panic!("{query}: {e}")))
}

const ALL: &str = "FOR d IN c COLLECT AGGREGATE n = COUNT(d.x), k = COUNT_DISTINCT(d.x), \
                   u = UNIQUE(d.x) RETURN [n, k, u]";

#[test]
fn equal_values_are_those_of_the_equality_operator() {
    for (values, expected) in [
        // One value however it is written, and the first stays as it was.
        (json!([2, 2.0, 2]), json!([3, 1, [2]])),
        (json!([2.0, 2]), json!([2, 1, [2.0]])),
        (json!([0, -0.0]), json!([2, 1, [0]])),
        // Integers beyond 2^53 are not rounded together.
        (
            json!([9007199254740993_u64, 9007199254740992_u64]),
            json!([2, 2, [9007199254740993_u64, 9007199254740992_u64]]),
        ),
        // A null is a value.
        (json!([null, 1, null]), json!([3, 2, [null, 1]])),
        (json!([null]), json!([1, 1, [null]])),
        // Kinds are not converted, texts are compared as they are.
        (
            json!([1, "1", true, [1], [], {}, "", false, 0]),
            json!([9, 9, [1, "1", true, [1], [], {}, "", false, 0]]),
        ),
        (
            json!(["\u{e9}", "e\u{301}", "\u{c9}"]),
            json!([3, 3, ["\u{e9}", "e\u{301}", "\u{c9}"]]),
        ),
        // The order counts in an array and not in an object.
        (
            json!([{"a": 1, "b": 2}, {"b": 2.0, "a": 1}, [1, 2], [2, 1]]),
            json!([4, 3, [{"a": 1, "b": 2}, [1, 2], [2, 1]]]),
        ),
        // What runs together when written side by side stays apart.
        (
            json!([["ab"], ["a", "b"]]),
            json!([2, 2, [["ab"], ["a", "b"]]]),
        ),
    ] {
        let found = over(values.as_array().unwrap().clone(), ALL);
        // Compared as text: `2` and `2.0` are different answers here.
        assert_eq!(found.to_string(), json!([expected]).to_string(), "{values}");
    }
}

#[test]
fn each_equals_its_array_function_over_the_group() {
    let mut seed = 751_u64;
    let mut random = |n: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    for _ in 0..200 {
        let values: Vec<Value> = (0..random(30))
            .map(|_| match random(8) {
                0 => json!(null),
                1 => json!(random(3)),
                2 => json!(random(3) as f64),
                3 => json!(random(3) as f64 / 2.0),
                4 => json!(random(3).to_string()),
                5 => json!([random(2), random(2) as f64]),
                6 => json!({"a": random(2)}),
                _ => json!(random(2) == 0),
            })
            .collect();
        for key in ["", "g = d.i < 9"] {
            let shown = format!("{values:?} {key}");
            let grouped = over(
                values.clone(),
                &format!(
                    "FOR d IN c COLLECT {key} AGGREGATE n = COUNT(d.x), k = COUNT_DISTINCT(d.x), \
                     u = UNIQUE(d.x) INTO xs = d.x WITH COUNT INTO rows \
                     RETURN [n == rows, n == LENGTH(xs), k == LENGTH(UNIQUE(xs)), u == UNIQUE(xs), \
                     TYPENAME(n), k <= n]"
                ),
            );
            for group in grouped.as_array().unwrap() {
                assert_eq!(
                    group,
                    &json!([true, true, true, true, "number", true]),
                    "{shown}"
                );
            }
        }
    }
}

#[test]
fn over_no_rows_they_are_zero_and_an_empty_list() {
    assert_eq!(over(vec![], ALL), json!([[0, 0, []]]));
    assert_eq!(
        over(
            vec![],
            "FOR d IN c COLLECT k = d.x AGGREGATE n = COUNT(1) RETURN n"
        ),
        json!([])
    );
}

#[test]
fn a_missing_field_is_counted_as_the_null_it_reads() {
    let rows = json!([{"a": 1}, {}, {"a": null}, {"a": 2}]);
    let query = "FOR d IN c COLLECT AGGREGATE rows = COUNT(1), all = COUNT(d.x.a), \
                 given = SUM(d.x.a != null ? 1 : 0), k = COUNT_DISTINCT(d.x.a) \
                 RETURN [rows, all, given, k]";
    assert_eq!(
        over(rows.as_array().unwrap().clone(), query),
        json!([[4, 4, 2.0, 3]])
    );
}

#[test]
fn counts_are_integers_and_names_have_any_case() {
    let found = over(
        vec![json!("a"), json!("a")],
        "FOR d IN c COLLECT AGGREGATE n = count(d.x), k = Count_Distinct(d.x), u = unique(d.x) \
         FILTER n == 2 RETURN { n, k, u }",
    );
    assert_eq!(found.to_string(), r#"[{"k":1,"n":2,"u":["a"]}]"#);
}

#[test]
fn an_argument_that_fails_fails_the_query() {
    let data = InMemoryDataset::new().with_collection("c", vec![json!({"x": "a"})]);
    for function in ["COUNT", "COUNT_DISTINCT", "UNIQUE"] {
        let query = format!("FOR d IN c COLLECT AGGREGATE n = {function}(d.x - 1) RETURN n");
        assert_eq!(
            parse_and_execute(&query, &data, &HashMap::new()),
            Err(ExecutionError::ExpectedNumber),
            "{function}"
        );
    }
}

#[test]
fn another_function_is_refused_with_the_ones_there_are() {
    let refused = |function: &str| {
        let query = format!("FOR d IN c COLLECT AGGREGATE n = {function}(d.x) RETURN n");
        parse_and_plan(&query).expect_err(&query).to_string()
    };
    let known = "AGGREGATE takes SUM, AVG, MIN, MAX, MEDIAN, PERCENTILE, VARIANCE, \
                 VARIANCE_SAMPLE, STDDEV, STDDEV_SAMPLE, COUNT, COUNT_DISTINCT or UNIQUE";
    // A function of the language is not an unknown one.
    assert_eq!(
        refused("LENGTH"),
        format!("`LENGTH` is not an aggregate: {known}")
    );
    assert_eq!(
        refused("COUNT_DISTINC"),
        format!("`COUNT_DISTINC` is not an aggregate: {known}; did you mean `COUNT_DISTINCT`?")
    );
    assert_eq!(
        refused("HISTOGRAM"),
        format!("`HISTOGRAM` is not an aggregate: {known}")
    );
}
