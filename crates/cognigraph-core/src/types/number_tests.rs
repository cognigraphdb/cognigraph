use std::cmp::Ordering;

use serde_json::{Number, json};

use super::*;

fn n(value: serde_json::Value) -> Number {
    match value {
        serde_json::Value::Number(n) => n,
        other => panic!("not a number: {other}"),
    }
}

const ABOVE: u64 = 9_007_199_254_740_993;
const BELOW: u64 = 9_007_199_254_740_992;

#[test]
fn integers_compare_by_value_above_two_to_the_53() {
    assert_eq!(
        number_cmp(&n(json!(ABOVE)), &n(json!(BELOW))),
        Ordering::Greater
    );
    assert_eq!(
        number_cmp(&n(json!(u64::MAX)), &n(json!(i64::MIN))),
        Ordering::Greater
    );
    assert_eq!(number_cmp(&n(json!(-3)), &n(json!(-3))), Ordering::Equal);
}

#[test]
fn an_integer_and_a_float_compare_as_exact_values() {
    let below_as_float = n(json!(BELOW as f64));
    assert_eq!(
        number_cmp(&n(json!(BELOW)), &below_as_float),
        Ordering::Equal
    );
    assert_eq!(
        number_cmp(&n(json!(ABOVE)), &below_as_float),
        Ordering::Greater
    );
    assert_eq!(
        number_cmp(&below_as_float, &n(json!(ABOVE))),
        Ordering::Less
    );
    assert_eq!(number_cmp(&n(json!(2)), &n(json!(2.5))), Ordering::Less);
    assert_eq!(number_cmp(&n(json!(3)), &n(json!(2.5))), Ordering::Greater);
    assert_eq!(number_cmp(&n(json!(-3)), &n(json!(-2.5))), Ordering::Less);
    assert_eq!(
        number_cmp(&n(json!(-2)), &n(json!(-2.5))),
        Ordering::Greater
    );
    assert_eq!(number_cmp(&n(json!(0)), &n(json!(-0.0))), Ordering::Equal);
    assert_eq!(
        number_cmp(&n(json!(u64::MAX)), &n(json!(1e300))),
        Ordering::Less
    );
    assert_eq!(
        number_cmp(&n(json!(i64::MIN)), &n(json!(-1e300))),
        Ordering::Greater
    );
}

#[test]
fn floats_compare_as_doubles() {
    assert_eq!(number_cmp(&n(json!(0.1)), &n(json!(0.2))), Ordering::Less);
    assert_eq!(number_cmp(&n(json!(-0.0)), &n(json!(0.0))), Ordering::Equal);
}

#[test]
fn identity_matches_equality() {
    let values = [
        json!(0),
        json!(-0.0),
        json!(0.0),
        json!(1),
        json!(1.0),
        json!(1.5),
        json!(BELOW),
        json!(BELOW as f64),
        json!(ABOVE),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(1e300),
        json!(-2.5),
    ];
    for a in &values {
        for b in &values {
            let (a, b) = (n(a.clone()), n(b.clone()));
            assert_eq!(
                number_identity(&a) == number_identity(&b),
                number_cmp(&a, &b) == Ordering::Equal,
                "{a} vs {b}"
            );
        }
    }
}

#[test]
fn equal_numbers_lists_every_spelling() {
    let texts = |value: serde_json::Value| -> Vec<String> {
        let mut out: Vec<String> = equal_numbers(&n(value))
            .iter()
            .map(|n| n.to_string())
            .collect();
        out.sort();
        out
    };
    assert_eq!(texts(json!(7)), ["7", "7.0"]);
    assert_eq!(texts(json!(7.0)), ["7", "7.0"]);
    assert_eq!(texts(json!(0)), ["-0.0", "0", "0.0"]);
    assert_eq!(texts(json!(1.5)), ["1.5"]);
    // No double is exactly ABOVE.
    assert_eq!(texts(json!(ABOVE)), ["9007199254740993"]);
    assert_eq!(
        texts(json!(BELOW)),
        ["9007199254740992", "9007199254740992.0"]
    );
    assert_eq!(texts(json!(1e300)), ["1e+300"]);
}

/// Every pair of integers and halves around the bounds of what is compared
/// as doubles, against twice their values as integers.
#[test]
fn numbers_around_the_exact_doubles_compare_by_value() {
    let edge = 1_i64 << 53;
    let mut numbers: Vec<(Number, i128)> = Vec::new();
    for center in [-edge, 0, edge, i64::MAX - 2, i64::MIN + 2] {
        for step in -2..=2 {
            let integer = center + step;
            numbers.push((n(json!(integer)), i128::from(integer) * 2));
            let float = integer as f64;
            numbers.push((n(json!(float)), float as i128 * 2));
            let half = step as f64 + 0.5;
            numbers.push((n(json!(half)), (half * 2.0) as i128));
        }
    }
    numbers.push((n(json!(u64::MAX)), i128::from(u64::MAX) * 2));
    numbers.push((n(json!(-0.0)), 0));
    for (left, l) in &numbers {
        for (right, r) in &numbers {
            assert_eq!(number_cmp(left, right), l.cmp(r), "{left} and {right}");
        }
    }
}
