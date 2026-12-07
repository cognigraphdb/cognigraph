//! A join filter `b.path == <expr>` is served by a hash lookup only when
//! `<expr>` does not read the inner variable `b`. Wherever `b` hides inside
//! `<expr>` (a conditional, a field access on a call, a function argument,
//! an array or object, an operator), the filter answers exactly what the
//! same comparison answers when written so that it cannot use the lookup.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn data() -> InMemoryDataset {
    InMemoryDataset::new()
        .with_collection(
            "outer",
            vec![
                json!({"_key": "a1", "k": "x", "j": 1}),
                json!({"_key": "a2", "k": "y", "j": 2}),
                json!({"_key": "a3", "k": "z", "j": 3}),
            ],
        )
        .with_collection(
            "inner",
            vec![
                json!({"_key": "b1", "k": "x", "j": 1}),
                json!({"_key": "b2", "k": "y", "j": 2}),
                json!({"_key": "b3", "k": "q", "j": 7}),
            ],
        )
}

fn run(query: &str) -> Vec<Value> {
    parse_and_execute(query, &data(), &HashMap::new()).unwrap_or_else(|e| panic!("{query}: {e:?}"))
}

#[test]
fn a_key_that_reads_the_inner_variable_is_not_a_join_key() {
    for (path, expr) in [
        ("k", r#"(b.j == 1 ? "x" : "y")"#),
        ("k", r#"(true ? b.k : a.k)"#),
        ("k", r#"(false ? a.k : b.k)"#),
        ("k", "FIRST([b]).k"),
        ("k", "FIRST([b.k])"),
        ("k", "({v: b.k}).v"),
        ("k", "LOWER(b.k)"),
        ("j", "-(-b.j)"),
        ("j", "b.j + 0"),
        ("j", "0 + b.j"),
        ("k", r#"(a.j > 1 ? FIRST([b]).k : (b.j > 1 ? b.k : "x"))"#),
    ] {
        let joined = run(&format!(
            "FOR a IN outer FOR b IN inner FILTER b.{path} == {expr} RETURN [a._key, b._key]"
        ));
        // `(…) == true` is not a `b.path == expr` conjunct, so it scans.
        let scanned = run(&format!(
            "FOR a IN outer FOR b IN inner FILTER (b.{path} == {expr}) == true \
             RETURN [a._key, b._key]"
        ));
        assert_eq!(joined, scanned, "b.{path} == {expr}");
        assert!(!joined.is_empty(), "b.{path} == {expr}");
    }
}

#[test]
fn a_key_fixed_by_the_outer_row_still_joins() {
    for (expr, expected) in [
        ("a.k", json!([["a1", "b1"], ["a2", "b2"]])),
        ("FIRST([a]).k", json!([["a1", "b1"], ["a2", "b2"]])),
        (
            r#"(a.j == 1 ? "y" : "x")"#,
            json!([["a1", "b2"], ["a2", "b1"], ["a3", "b1"]]),
        ),
    ] {
        let rows = run(&format!(
            "FOR a IN outer FOR b IN inner FILTER b.k == {expr} RETURN [a._key, b._key]"
        ));
        assert_eq!(Value::Array(rows), expected, "{expr}");
    }
}

/// Rows the `FOR b` stage produced under EXPLAIN ANALYZE: the matching pairs
/// when the join is answered by lookup, every pair when it is not.
fn rows_of_for_b(query: &str) -> Value {
    let report = run(&format!("EXPLAIN ANALYZE {query}"));
    report[0]["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["stage"] == "FOR b")
        .unwrap_or_else(|| panic!("{query}: no FOR b stage"))["rows"]
        .clone()
}

#[test]
fn a_key_bound_by_the_outer_loop_is_answered_by_lookup_in_either_order() {
    // Three outer rows, three inner rows, two matching pairs (x and y).
    for filter in ["b.k == a.k", "a.k == b.k"] {
        assert_eq!(
            rows_of_for_b(&format!(
                "FOR a IN outer FOR b IN inner FILTER {filter} RETURN [a._key, b._key]"
            )),
            json!(2),
            "{filter}"
        );
    }
    // Without a usable key the inner loop expands every pair.
    assert_eq!(
        rows_of_for_b("FOR a IN outer FOR b IN inner FILTER (b.k == a.k) == true RETURN 1"),
        json!(9)
    );
}
