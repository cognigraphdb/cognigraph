//! CGQL compares, groups and writes integers exactly. Two integers are equal
//! only when their values are; an integer equals a float only when the float
//! is that exact integer. Integer literals stay integers, integer arithmetic
//! stays integral while it is exact, and `CONCAT` and `TO_STRING` print a
//! number the same way.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

/// Two ids one apart above 2^53, where they share a double.
const ABOVE: u64 = 9_007_199_254_740_993;
const BELOW: u64 = 9_007_199_254_740_992;

fn data() -> InMemoryDataset {
    InMemoryDataset::new().with_collection(
        "ids",
        vec![
            json!({"_key": "a", "big": ABOVE}),
            json!({"_key": "b", "big": BELOW}),
            json!({"_key": "c", "big": ABOVE}),
        ],
    )
}

fn run(query: &str) -> Vec<Value> {
    parse_and_execute(query, &data(), &HashMap::new()).unwrap_or_else(|e| panic!("{query}: {e:?}"))
}

fn one(query: &str) -> Value {
    let rows = run(query);
    assert_eq!(rows.len(), 1, "{query}: {rows:?}");
    rows[0].clone()
}

#[test]
fn equality_and_membership_tell_ids_above_two_to_the_53_apart() {
    assert_eq!(
        run(&format!(
            "FOR d IN ids FILTER d.big == {ABOVE} SORT d._key RETURN d._key"
        )),
        [json!("a"), json!("c")]
    );
    assert_eq!(
        run(&format!(
            "FOR d IN ids FILTER d.big != {ABOVE} RETURN d._key"
        )),
        [json!("b")]
    );
    assert_eq!(
        run(&format!(
            "FOR d IN ids FILTER d.big IN [{BELOW}] RETURN d._key"
        )),
        [json!("b")]
    );
    assert_eq!(
        run(&format!(
            "FOR d IN ids FILTER d.big < {ABOVE} RETURN d._key"
        )),
        [json!("b")]
    );
    assert_eq!(one(&format!("RETURN {ABOVE} > {BELOW}")), json!(true));
    assert_eq!(
        one(&format!("RETURN SORTED([{ABOVE}, {BELOW}, {ABOVE}.5])")),
        json!([BELOW, ABOVE, 9_007_199_254_740_993.5_f64])
    );
    assert_eq!(
        run("FOR d IN ids SORT d.big DESC, d._key RETURN d._key"),
        [json!("a"), json!("c"), json!("b")]
    );
}

#[test]
fn collect_and_distinct_keep_ids_above_two_to_the_53_apart() {
    assert_eq!(
        run("FOR d IN ids COLLECT big = d.big WITH COUNT INTO n SORT big RETURN [big, n]"),
        [json!([BELOW, 1]), json!([ABOVE, 2])]
    );
    assert_eq!(
        run("FOR d IN ids RETURN DISTINCT d.big").len(),
        2,
        "two distinct ids"
    );
}

#[test]
fn an_integer_equals_a_float_only_when_the_float_is_that_integer() {
    assert_eq!(one("RETURN 2 == 2.0"), json!(true));
    assert_eq!(one("RETURN -0.0 == 0"), json!(true));
    assert_eq!(one("RETURN 2 == 2.5"), json!(false));
    // The double nearest to ABOVE is BELOW.
    assert_eq!(one(&format!("RETURN {ABOVE} == {BELOW}.0")), json!(false));
    assert_eq!(one(&format!("RETURN {BELOW} == {BELOW}.0")), json!(true));
    assert_eq!(one(&format!("RETURN {ABOVE} > {BELOW}.0")), json!(true));
    assert_eq!(one("RETURN 3 < 3.5 AND 3.5 < 4"), json!(true));
}

#[test]
fn integer_literals_and_exact_integer_arithmetic_stay_integers() {
    assert_eq!(one("RETURN 1"), json!(1));
    assert_eq!(one("RETURN -1"), json!(-1));
    assert_eq!(one(&format!("RETURN {ABOVE}")), json!(ABOVE));
    // Above i64::MAX a literal is still an integer, as u64.
    assert_eq!(one("RETURN 18446744073709551615"), json!(u64::MAX));
    assert_eq!(one("RETURN 1 + 1"), json!(2));
    assert_eq!(one("RETURN 7 - 10"), json!(-3));
    assert_eq!(one("RETURN 6 * 7"), json!(42));
    assert_eq!(one("RETURN 6 / 2"), json!(3));
    assert_eq!(one(&format!("RETURN {BELOW} + 1")), json!(ABOVE));
    // Not exact as an integer: a float.
    assert_eq!(one("RETURN 7 / 2"), json!(3.5));
    assert_eq!(one("RETURN 1.5 * 2"), json!(3.0));
    assert_eq!(one("RETURN 1.0"), json!(1.0));
    // Past i64::MAX the result is still an integer, as u64.
    assert_eq!(
        one("RETURN 9223372036854775807 + 1"),
        json!(9_223_372_036_854_775_808_u64)
    );
    assert_eq!(
        one("RETURN 18446744073709551615 + 1"),
        json!(1.8446744073709552e19)
    );
    assert_eq!(one("RETURN 1 / 0"), Value::Null);
    // Unary minus keeps an integer.
    assert_eq!(one("LET x = 4 RETURN -x"), json!(-4));
    assert_eq!(one("LET x = 2.5 RETURN -x"), json!(-2.5));
}

#[test]
fn set_functions_compare_nested_numbers_like_equality() {
    assert_eq!(
        one("RETURN INTERSECTION([[1, 2], [3]], [[1.0, 2.0]])"),
        json!([[1, 2]])
    );
    assert_eq!(
        one("RETURN UNIQUE([[1], [1.0], {n: 2}, {n: 2.0}])"),
        json!([[1], {"n": 2}])
    );
    assert_eq!(one("RETURN MINUS([1, 2, 3], [2.0])"), json!([1, 3]));
    assert_eq!(
        one(&format!("RETURN LENGTH(UNIQUE([{ABOVE}, {BELOW}]))")),
        json!(2)
    );
}

#[test]
fn concat_and_to_string_print_numbers_alike() {
    for (expr, text) in [
        ("1", "1"),
        ("3 + 1", "4"),
        ("2 * 1.5", "3"),
        ("0.5", "0.5"),
        ("-2.25", "-2.25"),
        (&format!("{ABOVE}") as &str, "9007199254740993"),
        // 2^53 as a double keeps its fraction: past it, doubles skip integers.
        ("9007199254740992.0", "9007199254740992.0"),
        ("4096.0", "4096"),
    ] {
        assert_eq!(
            one(&format!("RETURN CONCAT(\"v\", {expr})")),
            json!(format!("v{text}")),
            "{expr}"
        );
        assert_eq!(
            one(&format!("RETURN TO_STRING({expr})")),
            json!(text),
            "{expr}"
        );
    }
}
