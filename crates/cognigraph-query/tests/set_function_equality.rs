//! `UNIQUE`, `SORTED_UNIQUE`, `INTERSECTION` and `MINUS` treat two values
//! as one exactly when `==` says they are equal, at every depth: a stored
//! integer inside an array or object equals the same number written as a
//! float, as it does for `==` and `IN`. Bind variables carry the integers,
//! since CGQL literals are always floats.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn universe() -> Vec<Value> {
    serde_json::from_str(
        r#"[1, 1.0, -0.0, 0, 2.5, u64max, "1", null, true,
            [1], [1.0], [-0.0], [0], [[2]], [[2.0]], [1, 2], [2, 1],
            {"a": 1}, {"a": 1.0}, {"a": {"b": [3]}}, {"a": {"b": [3.0]}},
            {"a": 1, "b": 2}, {"b": 2.0, "a": 1.0}, [], {}]"#
            .replace("u64max", &u64::MAX.to_string())
            .as_str(),
    )
    .unwrap()
}

fn run(query: &str, binds: &HashMap<String, Value>) -> Value {
    let rows = parse_and_execute(query, &InMemoryDataset::new(), binds)
        .unwrap_or_else(|e| panic!("{query}: {e:?}"));
    rows.into_iter().next().unwrap()
}

fn count(query: &str, binds: &HashMap<String, Value>) -> f64 {
    run(query, binds)
        .as_f64()
        .unwrap_or_else(|| panic!("{query}: not a number"))
}

fn binds(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
    pairs
        .iter()
        .map(|(name, value)| (name.to_string(), value.clone()))
        .collect()
}

#[test]
fn nested_integers_and_floats_are_one_value() {
    let a = json!([[1], [1.0], {"a": 1}, {"a": 1.0}, [[2]], [[2.0]], 3, 3.0]);
    let got = run("RETURN UNIQUE(@a)", &binds(&[("a", a)]));
    assert_eq!(got, json!([[1], {"a": 1}, [[2]], 3]));
}

#[test]
fn every_pair_is_one_value_exactly_when_equal() {
    let all = universe();
    for x in &all {
        for y in &all {
            let b = binds(&[("x", x.clone()), ("y", y.clone())]);
            let equal = run("RETURN @x == @y", &b) == json!(true);
            let pair = json!([x, y]);
            let expected_len = if equal { 1 } else { 2 };
            for (label, query) in [
                ("UNIQUE", "RETURN LENGTH(UNIQUE([@x, @y]))"),
                ("SORTED_UNIQUE", "RETURN LENGTH(SORTED_UNIQUE([@x, @y]))"),
            ] {
                assert_eq!(count(query, &b), expected_len as f64, "{label} of {pair}");
            }
            assert_eq!(
                count("RETURN LENGTH(INTERSECTION([@x], [@y]))", &b),
                if equal { 1.0 } else { 0.0 },
                "INTERSECTION of {pair}"
            );
            assert_eq!(
                count("RETURN LENGTH(MINUS([@x], [@y]))", &b),
                if equal { 0.0 } else { 1.0 },
                "MINUS of {pair}"
            );
            assert_eq!(run("RETURN @x IN [@y]", &b), json!(equal), "IN of {pair}");
        }
    }
}

#[test]
fn sorted_unique_drops_a_tie_that_is_not_adjacent_in_the_input() {
    // `[1]` and `[1.0]` sort as a tie and keep their input order, so the
    // second `[1]` ends next to `[1.0]`, not next to the first `[1]`.
    let a = json!([[1], [1.0], [1], [0]]);
    let got = run("RETURN SORTED_UNIQUE(@a)", &binds(&[("a", a)]));
    assert_eq!(got, json!([[0], [1]]));
}
