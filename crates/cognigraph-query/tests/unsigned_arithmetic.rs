//! Integer arithmetic stays exact across the signed and unsigned 64-bit
//! ranges: `+`, `-`, `*`, an exact `/` and unary `-` give an integer whenever
//! the mathematical result lies between -2^63 and 2^64 - 1, whichever kind
//! of integer each operand is. Only a result outside that range, or a
//! division with a remainder, is computed as a double.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

const I64_MIN: i64 = i64::MIN;
const TWO_TO_63: u64 = 9_223_372_036_854_775_808;

fn data() -> InMemoryDataset {
    InMemoryDataset::new().with_collection(
        "ids",
        vec![
            json!({"_key": "a", "_id": "ids/a", "big": TWO_TO_63 + 1, "max": u64::MAX, "min": I64_MIN}),
            json!({"_key": "b", "_id": "ids/b", "big": TWO_TO_63, "max": u64::MAX - 1, "min": -1}),
        ],
    )
}

fn one_with(query: &str, bind_vars: &HashMap<String, Value>) -> Value {
    let rows =
        parse_and_execute(query, &data(), bind_vars).unwrap_or_else(|e| panic!("{query}: {e:?}"));
    assert_eq!(rows.len(), 1, "{query}: {rows:?}");
    rows[0].clone()
}

fn one(query: &str) -> Value {
    one_with(query, &HashMap::new())
}

/// The value is exactly this integer: equal as JSON and not a double.
fn assert_integer(query: &str, expected: Value) {
    let got = one(query);
    assert!(
        got.is_i64() || got.is_u64(),
        "{query}: expected the integer {expected}, got {got}"
    );
    assert_eq!(got, expected, "{query}");
}

#[test]
fn literals_combine_exactly_across_the_signed_and_unsigned_ranges() {
    // Two unsigned operands that share a double.
    assert_integer("RETURN 9223372036854775809 - 9223372036854775808", json!(1));
    assert_integer(
        "RETURN 18446744073709551615 - 18446744073709551614",
        json!(1),
    );
    // A signed result from unsigned operands, and an unsigned one from signed.
    assert_integer(
        "RETURN 9223372036854775808 - 18446744073709551615",
        json!(-9_223_372_036_854_775_807_i64),
    );
    assert_integer("RETURN 9223372036854775807 + 1", json!(TWO_TO_63));
    assert_integer("RETURN -1 + 9223372036854775808", json!(i64::MAX));
    assert_integer("RETURN 0 - 9223372036854775808", json!(I64_MIN));
    assert_integer("RETURN 18446744073709551615 + 0", json!(u64::MAX));
    assert_integer(
        "RETURN 4294967296 * 4294967295",
        json!(18_446_744_069_414_584_320_u64),
    );
    assert_integer("RETURN 18446744073709551614 / 2", json!(i64::MAX));
    assert_integer(
        "RETURN 18446744073709551615 / 18446744073709551615",
        json!(1),
    );
    assert_integer("RETURN 9223372036854775808 * -1", json!(I64_MIN));
}

#[test]
fn equality_with_the_original_survives_adding_zero() {
    assert_eq!(
        one("RETURN 18446744073709551615 + 0 == 18446744073709551615"),
        json!(true)
    );
    assert_eq!(
        one("RETURN 9223372036854775809 * 1 == 9223372036854775808"),
        json!(false)
    );
}

#[test]
fn unary_minus_and_division_reach_the_ends_of_the_range() {
    assert_integer("LET x = 9223372036854775808 RETURN -x", json!(I64_MIN));
    assert_integer(
        "LET x = 9223372036854775808 RETURN -x / -1",
        json!(TWO_TO_63),
    );
    assert_integer(
        "LET x = 0 - 9223372036854775808 RETURN -x",
        json!(TWO_TO_63),
    );
}

#[test]
fn only_results_outside_64_bits_or_inexact_divisions_become_doubles() {
    assert_eq!(
        one("RETURN 18446744073709551615 + 1"),
        json!(18_446_744_073_709_551_616.0_f64)
    );
    assert_eq!(
        one("RETURN 0 - 9223372036854775809"),
        json!(-9_223_372_036_854_775_809.0_f64)
    );
    assert_eq!(
        one("RETURN 18446744073709551615 * 2"),
        json!(36_893_488_147_419_103_230.0_f64)
    );
    assert_eq!(
        one("RETURN 18446744073709551615 * 18446744073709551615"),
        json!(340_282_366_920_938_463_426_481_119_284_349_108_225.0_f64)
    );
    assert_eq!(
        one("LET x = 9223372036854775809 RETURN -x"),
        json!(-9_223_372_036_854_775_809.0_f64)
    );
    assert_eq!(
        one("RETURN 18446744073709551615 / 2"),
        json!(9_223_372_036_854_775_807.5_f64)
    );
    assert_eq!(one("RETURN 18446744073709551615 / 0"), Value::Null);
    assert_eq!(
        one("RETURN 9223372036854775808 + 0.5"),
        json!(9.223372036854776e18)
    );
}

#[test]
fn bind_values_combine_exactly() {
    let all = HashMap::from([
        ("a".to_string(), json!(u64::MAX)),
        ("b".to_string(), json!(u64::MAX - 1)),
        ("c".to_string(), json!(I64_MIN)),
    ]);
    for (query, expected) in [
        ("RETURN @a - @b", json!(1)),
        ("RETURN @b - @a", json!(-1)),
        ("RETURN @c + @a", json!(i64::MAX)),
        ("RETURN @c * -1", json!(TWO_TO_63)),
        ("RETURN @b / 2", json!(i64::MAX)),
    ] {
        // Only the binds the query names: an unused one is refused.
        let binds = all
            .iter()
            .filter(|(name, _)| query.contains(&format!("@{name}")))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let got = one_with(query, &binds);
        assert!(got.is_i64() || got.is_u64(), "{query}: {got}");
        assert_eq!(got, expected, "{query}");
    }
}

#[test]
fn stored_values_combine_exactly() {
    let rows = parse_and_execute(
        "FOR d IN ids SORT d._key RETURN [d.big - 9223372036854775808, d.max - d.big, d.min + d.max, -d.min]",
        &data(),
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(
        rows,
        [
            json!([1, 9_223_372_036_854_775_806_u64, i64::MAX, TWO_TO_63]),
            json!([0, 9_223_372_036_854_775_806_u64, u64::MAX - 2, 1]),
        ]
    );
    for row in &rows {
        for value in row.as_array().unwrap() {
            assert!(value.is_i64() || value.is_u64(), "{row}");
        }
    }
}
