//! String, array and date built-ins clamp or return null on huge, negative
//! and fractional arguments, given as literals or as bind variables, rather
//! than overflowing.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

/// Above u64::MAX: a CGQL literal this large is a double.
const HUGE: &str = "99999999999999999999";

fn one(query: &str) -> Value {
    with_binds(query, HashMap::new())
}

fn with_binds(query: &str, binds: HashMap<String, Value>) -> Value {
    let rows = parse_and_execute(query, &InMemoryDataset::new(), &binds)
        .unwrap_or_else(|e| panic!("{query}: {e}"));
    rows.into_iter().next().unwrap()
}

fn bound(query: &str, name: &str, value: Value) -> Value {
    with_binds(query, HashMap::from([(name.to_string(), value)]))
}

#[test]
fn substring_clamps_huge_lengths_and_starts() {
    assert_eq!(
        one(&format!("RETURN SUBSTRING(\"abc\", 1, {HUGE})")),
        json!("bc")
    );
    assert_eq!(
        one("RETURN SUBSTRING(\"abc\", 1, 18446744073709551615)"),
        json!("bc")
    );
    assert_eq!(
        one(&format!("RETURN SUBSTRING(\"abc\", {HUGE})")),
        json!("")
    );
    assert_eq!(
        one(&format!("RETURN SUBSTRING(\"abc\", {HUGE}, 1)")),
        json!("")
    );
    assert_eq!(
        bound("RETURN SUBSTRING(\"abc\", 1, @n)", "n", json!(1e20)),
        json!("bc")
    );
    assert_eq!(
        bound("RETURN SUBSTRING(\"abc\", 1, @n)", "n", json!(u64::MAX)),
        json!("bc")
    );
    assert_eq!(
        bound("RETURN SUBSTRING(\"abc\", @n, 1)", "n", json!(u64::MAX)),
        json!("")
    );
    // Negative arguments are null; fractions truncate toward zero.
    assert_eq!(
        one(&format!("RETURN SUBSTRING(\"abc\", -{HUGE})")),
        Value::Null
    );
    assert_eq!(
        one(&format!("RETURN SUBSTRING(\"abc\", 0, -{HUGE})")),
        Value::Null
    );
    assert_eq!(one("RETURN SUBSTRING(\"abc\", 1.7, 1.9)"), json!("b"));
}

#[test]
fn slice_clamps_huge_lengths_and_starts() {
    assert_eq!(
        one(&format!("RETURN SLICE([1, 2, 3], 1, {HUGE})")),
        json!([2, 3])
    );
    assert_eq!(
        one("RETURN SLICE([1, 2, 3], 1, 18446744073709551615)"),
        json!([2, 3])
    );
    assert_eq!(one(&format!("RETURN SLICE([1, 2, 3], {HUGE})")), json!([]));
    assert_eq!(
        one(&format!("RETURN SLICE([1, 2, 3], {HUGE}, 1)")),
        json!([])
    );
    assert_eq!(
        one(&format!("RETURN SLICE([1, 2, 3], -{HUGE})")),
        json!([1, 2, 3])
    );
    assert_eq!(
        one(&format!("RETURN SLICE([1, 2, 3], 1, -{HUGE})")),
        json!([])
    );
    assert_eq!(
        bound("RETURN SLICE([1, 2, 3], 1, @n)", "n", json!(1e20)),
        json!([2, 3])
    );
    assert_eq!(
        bound("RETURN SLICE([1, 2, 3], 1, @n)", "n", json!(u64::MAX)),
        json!([2, 3])
    );
    assert_eq!(
        bound("RETURN SLICE([1, 2, 3], @n, 1)", "n", json!(i64::MIN)),
        json!([1])
    );
    assert_eq!(one("RETURN SLICE([1, 2, 3], 0.9, 1.9)"), json!([1]));
}

#[test]
fn date_add_is_null_out_of_range() {
    for unit in ["days", "hours", "minutes", "seconds"] {
        for amount in [format!("-{HUGE}"), HUGE.to_string()] {
            assert_eq!(
                one(&format!(
                    "RETURN DATE_ADD(\"2026-01-01\", {amount}, \"{unit}\")"
                )),
                Value::Null,
                "{amount} {unit}"
            );
        }
        for amount in [json!(-1e20), json!(i64::MIN), json!(u64::MAX)] {
            assert_eq!(
                bound(
                    &format!("RETURN DATE_ADD(\"2026-01-01\", @n, \"{unit}\")"),
                    "n",
                    amount.clone()
                ),
                Value::Null,
                "{amount} {unit}"
            );
        }
    }
    // Results outside years 0000-9999 are null too.
    assert_eq!(
        one("RETURN DATE_ADD(\"9999-12-31\", 1, \"days\")"),
        Value::Null
    );
    assert_eq!(
        one("RETURN DATE_ADD(\"0000-01-01\", -1, \"days\")"),
        Value::Null
    );
    // A fraction of a unit is kept to the millisecond.
    assert_eq!(
        one("RETURN DATE_ADD(\"2026-01-01T00:00:00Z\", 1.5, \"days\")"),
        one("RETURN DATE_ADD(\"2026-01-01T00:00:00Z\", 36, \"hours\")")
    );
}
