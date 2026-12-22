//! A join filter `b.path == a.path` is answered by a hash lookup whatever
//! type the key has: numbers by exact value, booleans, null (a missing field
//! reads as null), strings, arrays and objects. The lookup returns the rows,
//! in the order, that the same comparison returns when it is written so that
//! it cannot use the lookup, and builds no row the filter would drop.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

/// Every kind of key, with spellings that are equal under `==` and
/// neighbours that are not.
fn keys() -> Vec<Value> {
    vec![
        json!(1),
        json!(1.0),
        json!(1.5),
        json!(0),
        json!(-0.0),
        json!(9007199254740992u64),
        json!(9007199254740993u64),
        json!(9007199254740992.0),
        json!(18446744073709551615u64),
        json!(-9223372036854775808i64),
        json!(true),
        json!(false),
        json!(null),
        json!("1"),
        json!(""),
        json!("true"),
        json!("null"),
        json!([]),
        json!([1]),
        json!([1.0]),
        json!(["1"]),
        json!([[1], 2]),
        json!({}),
        json!({"a": 1, "b": 2}),
        json!({"b": 2.0, "a": 1.0}),
        json!({"a": 1}),
        json!({"a": null}),
    ]
}

fn data() -> InMemoryDataset {
    let rows = |prefix: &str| {
        let mut docs: Vec<Value> = keys()
            .into_iter()
            .enumerate()
            .map(|(i, k)| json!({"_key": format!("{prefix}{i:02}"), "k": k}))
            .collect();
        // A missing field joins like a stored null.
        docs.push(json!({"_key": format!("{prefix}missing")}));
        docs
    };
    InMemoryDataset::new()
        .with_collection("outer", rows("a"))
        .with_collection("inner", rows("b"))
}

fn run(query: &str) -> Vec<Value> {
    parse_and_execute(query, &data(), &HashMap::new()).unwrap_or_else(|e| panic!("{query}: {e:?}"))
}

fn rows_of_for_b(query: &str, data: &InMemoryDataset) -> u64 {
    let report = parse_and_execute(&format!("EXPLAIN ANALYZE {query}"), data, &HashMap::new())
        .unwrap_or_else(|e| panic!("{query}: {e:?}"));
    report[0]["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["stage"] == "FOR b")
        .unwrap_or_else(|| panic!("{query}: no FOR b stage"))["rows"]
        .as_u64()
        .unwrap()
}

#[test]
fn a_join_on_any_type_of_key_answers_what_the_comparison_answers() {
    for filter in ["b.k == a.k", "a.k == b.k"] {
        let joined = run(&format!(
            "FOR a IN outer FOR b IN inner FILTER {filter} RETURN [a._key, b._key]"
        ));
        // `(…) == true` is not a `b.path == expr` conjunct, so it compares
        // every pair.
        let compared = run(&format!(
            "FOR a IN outer FOR b IN inner FILTER ({filter}) == true RETURN [a._key, b._key]"
        ));
        assert_eq!(joined, compared, "{filter}");
        assert!(joined.len() > keys().len(), "{filter}: {}", joined.len());
    }
}

#[test]
fn a_join_builds_only_the_pairs_that_match() {
    let join = "FOR a IN outer FOR b IN inner FILTER b.k == a.k RETURN 1";
    let matching = run(join).len() as u64;
    assert_eq!(rows_of_for_b(join, &data()), matching);
}

#[test]
fn a_correlated_subquery_looks_its_rows_up_by_any_type_of_key() {
    let subquery = |filter: &str| {
        run(&format!(
            "FOR a IN outer LET hits = (FOR b IN inner FILTER {filter} RETURN b._key) \
             RETURN [a._key, hits]"
        ))
    };
    assert_eq!(subquery("b.k == a.k"), subquery("(b.k == a.k) == true"));
}

/// The nesting limit stands where it stood: a value too deep to read does not
/// join, does not hide the rows that do, and does not fail a join it cannot
/// match.
#[test]
fn a_key_too_deep_to_read_never_matches_and_never_hides_a_match() {
    let mut deep = json!(1);
    for _ in 0..300 {
        deep = json!([deep]);
    }
    let data = InMemoryDataset::new()
        .with_collection(
            "outer",
            vec![
                json!({"_key": "a", "k": [1]}),
                json!({"_key": "s", "k": "x"}),
            ],
        )
        .with_collection(
            "inner",
            vec![
                json!({"_key": "deep", "k": deep}),
                json!({"_key": "b", "k": [1]}),
                json!({"_key": "c", "k": "x"}),
            ],
        );
    let rows = parse_and_execute(
        "FOR a IN outer FOR b IN inner FILTER b.k == a.k RETURN [a._key, b._key]",
        &data,
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(rows, vec![json!(["a", "b"]), json!(["s", "c"])]);
}
