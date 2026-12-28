//! `RANGE` makes a list of numbers, `REVERSE` turns one round, `POSITION`
//! says where a value stands in it, and `CONCAT_SEPARATOR` joins it.

use std::collections::HashMap;

use cognigraph_query::{ExecutionError, InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn query(query: &str) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute(query, &InMemoryDataset::new(), &HashMap::new())
}

/// The answer as JSON text, which tells `1` from `1.0`.
fn text(expression: &str) -> String {
    query(&format!("RETURN {expression}"))
        .unwrap_or_else(|e| panic!("{expression}: {e}"))
        .remove(0)
        .to_string()
}

#[track_caller]
fn all(cases: &[(&str, &str)]) {
    for (expression, wanted) in cases {
        assert_eq!(text(expression), *wanted, "{expression}");
    }
}

#[test]
fn a_range_holds_both_ends() {
    all(&[
        ("RANGE(1, 3)", "[1,2,3]"),
        ("RANGE(-2, 1)", "[-2,-1,0,1]"),
        ("RANGE(5, 5)", "[5]"),
        ("RANGE(1, 4, 2)", "[1,3]"),
        ("RANGE(1, 5, 2)", "[1,3,5]"),
        ("RANGE(1, 2, 5)", "[1]"),
        ("RANGE(3, 1, -1)", "[3,2,1]"),
        ("RANGE(10, 0, -4)", "[10,6,2]"),
        ("range(0, 1)", "[0,1]"),
    ]);
}

#[test]
fn a_range_that_starts_past_its_stop_is_empty() {
    all(&[
        ("RANGE(3, 1)", "[]"),
        ("RANGE(1, 0)", "[]"),
        ("RANGE(1, LENGTH([]))", "[]"),
        ("RANGE(1, 3, -1)", "[]"),
        ("RANGE(1.5, 1, 0.5)", "[]"),
        ("RANGE(1, 1.5, -0.5)", "[]"),
    ]);
    assert_eq!(
        query("FOR i IN RANGE(1, 0) RETURN i").unwrap(),
        [] as [Value; 0]
    );
}

#[test]
fn fractions_are_cut_off_unless_a_step_is_given() {
    all(&[
        ("RANGE(1.5, 3.9)", "[1,2,3]"),
        ("RANGE(-1.9, 1.9)", "[-1,0,1]"),
        ("RANGE(1.0, 2.0)", "[1,2]"),
        ("RANGE(1.5, 2.5, 1)", "[1.5,2.5]"),
        ("RANGE(1.5, 2.5, 0.5)", "[1.5,2.0,2.5]"),
        ("RANGE(-0.75, 1.1, 0.5)", "[-0.75,-0.25,0.25,0.75]"),
        ("RANGE(1, 0, -0.25)", "[1.0,0.75,0.5,0.25,0.0]"),
        // Whole steps from a whole number, whatever the stop is.
        ("RANGE(1, 3.5, 1)", "[1,2,3]"),
        ("RANGE(1, -1.5, -1)", "[1,0,-1]"),
        // Each number is counted from the start, so errors do not add up.
        ("LAST(RANGE(0, 1000, 0.1)) == 10000 * 0.1", "true"),
        ("LENGTH(RANGE(0, 1, 0.1))", "11"),
    ]);
}

#[test]
fn a_range_reaches_the_ends_of_64_bits() {
    all(&[
        (
            "RANGE(18446744073709551614, 18446744073709551615)",
            "[18446744073709551614,18446744073709551615]",
        ),
        (
            "RANGE(-9223372036854775808, -9223372036854775807)",
            "[-9223372036854775808,-9223372036854775807]",
        ),
        (
            "RANGE(9007199254740992, 9007199254740994)",
            "[9007199254740992,9007199254740993,9007199254740994]",
        ),
        (
            "RANGE(-9223372036854775808, 18446744073709551615, 9223372036854775808)",
            "[-9223372036854775808,0,9223372036854775808]",
        ),
        // Past them there are no whole numbers to count.
        ("RANGE(1e300, 1e301)", "null"),
        ("RANGE(-1e300, 0)", "null"),
        ("RANGE(-1e308, 1e308, 1e308)", "null"),
        ("LENGTH(RANGE(1, 1000000))", "1000000"),
    ]);
}

#[test]
fn what_is_no_range_is_null() {
    for value in ["null", "true", "\"1\"", "[1]", "{}"] {
        for expression in [
            format!("RANGE({value}, 3)"),
            format!("RANGE(1, {value})"),
            format!("RANGE(1, 3, {value})"),
        ] {
            assert_eq!(text(&expression), "null", "{expression}");
        }
    }
    all(&[("RANGE(1, 3, 0)", "null"), ("RANGE(1, 3, 0.0)", "null")]);
    // A null source has no rows, wherever the null comes from.
    assert_eq!(
        query("FOR i IN RANGE(1, null) RETURN i").unwrap(),
        [] as [Value; 0]
    );
}

#[test]
fn a_range_is_a_source_and_may_follow_a_row() {
    assert_eq!(
        query("FOR n IN [0, 2, 1] FOR i IN RANGE(1, n) RETURN [n, i]").unwrap(),
        [json!([2, 1]), json!([2, 2]), json!([1, 1])]
    );
}

#[test]
fn reverse_turns_a_list_or_a_text_round() {
    all(&[
        ("REVERSE([1, 2, 3])", "[3,2,1]"),
        (
            "REVERSE([[1, 2], null, { a: 1 }])",
            r#"[{"a":1},null,[1,2]]"#,
        ),
        ("REVERSE([1])", "[1]"),
        ("REVERSE([])", "[]"),
        ("REVERSE(\"foobar\")", "\"raboof\""),
        ("REVERSE(\"añ😀\")", "\"😀ña\""),
        ("REVERSE(\"\")", "\"\""),
        ("REVERSE(REVERSE([3, 1, 2]))", "[3,1,2]"),
        ("REVERSE(null)", "null"),
        ("REVERSE(12)", "null"),
        ("REVERSE(true)", "null"),
        ("REVERSE({ a: 1 })", "null"),
    ]);
}

#[test]
fn position_finds_the_first_equal_value() {
    all(&[
        ("POSITION([2, 4, 6, 8], 4)", "true"),
        ("POSITION([2, 4, 6, 8], 4, true)", "1"),
        ("POSITION([2, 4, 6, 8], 4, false)", "true"),
        ("POSITION([2, 4, 6, 8], 5)", "false"),
        ("POSITION([2, 4, 6, 8], 5, true)", "-1"),
        ("POSITION([1, 2, 2.0, 2], 2.0, true)", "1"),
        ("POSITION([], 1, true)", "-1"),
        // Equal as `==` has it, whatever the kind.
        ("POSITION([null], null, true)", "0"),
        ("POSITION([0, false, \"\"], null, true)", "-1"),
        ("POSITION([\"1\"], 1)", "false"),
        ("POSITION([[1, 2], [2, 1]], [2, 1], true)", "1"),
        ("POSITION([{ a: 1, b: 2 }], { b: 2.0, a: 1 }, true)", "0"),
        (
            "POSITION([9007199254740992, 9007199254740993], 9007199254740993, true)",
            "1",
        ),
        ("POSITION(null, 1)", "null"),
        ("POSITION(\"abc\", \"b\", true)", "null"),
        ("POSITION({ a: 1 }, 1)", "null"),
        ("POSITION([1], 1, null)", "null"),
        ("POSITION([1], 1, 1)", "null"),
        ("POSITION([1], 1, \"true\")", "null"),
    ]);
}

#[test]
fn position_sorts_rows_in_the_order_of_a_list() {
    assert_eq!(
        query(
            "LET order = [\"high\", \"low\", \"none\"] \
             FOR w IN [\"none\", \"high\", \"low\"] SORT POSITION(order, w, true) RETURN w"
        )
        .unwrap(),
        [json!("high"), json!("low"), json!("none")]
    );
}

#[test]
fn concat_separator_joins_values_or_one_list() {
    all(&[
        (
            "CONCAT_SEPARATOR(\", \", \"a\", \"b\", \"c\")",
            "\"a, b, c\"",
        ),
        (
            "CONCAT_SEPARATOR(\", \", [\"a\", \"b\", \"c\"])",
            "\"a, b, c\"",
        ),
        // A null is left out with its separator, an empty text is not.
        (
            "CONCAT_SEPARATOR(\", \", null, false, 0, true, \"\")",
            "\"false, 0, true, \"",
        ),
        (
            "CONCAT_SEPARATOR(\"-\", [null, \"a\", null, \"b\", null])",
            "\"a-b\"",
        ),
        ("CONCAT_SEPARATOR(\"-\", [\"\", \"\"])", "\"-\""),
        // Numbers as CONCAT prints them.
        (
            "CONCAT_SEPARATOR(\"/\", 1, 2.0, 2.5, 9007199254740993)",
            "\"1/2/2.5/9007199254740993\"",
        ),
        ("CONCAT_SEPARATOR(\"\", \"a\", \"b\")", "\"ab\""),
        ("CONCAT_SEPARATOR(\"·\", [\"é\", \"ü\"])", "\"é·ü\""),
        ("CONCAT_SEPARATOR(\"-\", [])", "\"\""),
        ("CONCAT_SEPARATOR(\"-\", null)", "\"\""),
        ("CONCAT_SEPARATOR(\"-\", [null])", "\"\""),
        ("CONCAT_SEPARATOR(\"-\", \"a\")", "\"a\""),
        // Lists and objects have no text, as in CONCAT.
        ("CONCAT_SEPARATOR(\"-\", [\"a\"], \"b\")", "null"),
        ("CONCAT_SEPARATOR(\"-\", [[\"a\"], \"b\"])", "null"),
        ("CONCAT_SEPARATOR(\"-\", { a: 1 })", "null"),
        ("CONCAT_SEPARATOR(null, \"a\", \"b\")", "null"),
        ("CONCAT_SEPARATOR(1, \"a\", \"b\")", "null"),
        ("CONCAT_SEPARATOR([\"-\"], \"a\")", "null"),
        (
            "SPLIT(CONCAT_SEPARATOR(\"|\", [\"a\", \"b\"]), \"|\")",
            r#"["a","b"]"#,
        ),
    ]);
}
