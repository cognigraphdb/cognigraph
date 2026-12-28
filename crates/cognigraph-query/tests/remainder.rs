//! `a % b` is what a division leaves: exact for integers of any size, with
//! the sign of `a`, and nothing where there is no division.

use std::collections::HashMap;

use cognigraph_query::{ExecutionError, InMemoryDataset, parse_and_execute, parse_and_plan};
use serde_json::{Value, json};

fn run(expression: &str) -> Result<Value, ExecutionError> {
    let query = format!("RETURN {expression}");
    parse_and_execute(&query, &InMemoryDataset::new(), &HashMap::new())
        .map(|mut rows| rows.remove(0))
}

/// The answer as JSON text, which tells `1` from `1.0`.
fn text(expression: &str) -> String {
    run(expression)
        .unwrap_or_else(|e| panic!("{expression}: {e}"))
        .to_string()
}

#[test]
fn it_has_the_sign_of_the_first_number() {
    for (expression, wanted) in [
        ("7 % 2", "1"),
        ("-7 % 2", "-1"),
        ("7 % -2", "1"),
        ("-7 % -2", "-1"),
        ("6 % 3", "0"),
        ("-6 % 3", "0"),
        ("0 % 5", "0"),
        ("2 % 7", "2"),
        ("7.5 % 2", "1.5"),
        ("-7.5 % 2", "-1.5"),
        ("7 % 2.5", "2.0"),
        ("7.0 % 2", "1.0"),
        // Nothing left is a plain zero, never a negative one.
        ("-6.0 % 3", "0.0"),
        ("-4.5 % 1.5", "0.0"),
    ] {
        assert_eq!(text(expression), wanted, "{expression}");
    }
}

#[test]
fn integers_of_any_size_are_exact() {
    for (expression, wanted) in [
        ("9007199254740993 % 10", "3"),
        ("9223372036854775807 % 10", "7"),
        ("18446744073709551615 % 10", "5"),
        ("18446744073709551615 % 18446744073709551614", "1"),
        ("5 % 18446744073709551615", "5"),
        ("-9223372036854775808 % 10", "-8"),
        // The one that overflows when it is divided as 64 bits.
        ("-9223372036854775808 % -1", "0"),
        (
            "-9223372036854775808 % 18446744073709551615",
            "-9223372036854775808",
        ),
    ] {
        assert_eq!(text(expression), wanted, "{expression}");
    }
}

#[test]
fn a_quotient_and_its_remainder_make_the_number_again() {
    for a in -20..=20 {
        for b in [-7, -3, -1, 1, 2, 5, 40] {
            let expression = format!("({a} - {a} % {b}) / {b} * {b} + {a} % {b}");
            assert_eq!(text(&expression), a.to_string(), "{expression}");
        }
    }
}

#[test]
fn there_is_none_of_a_division_by_zero_or_of_nothing() {
    for expression in [
        "7 % 0",
        "7 % 0.0",
        "7.5 % 0",
        "0 % 0",
        "null % 2",
        "2 % null",
        "null % null",
        "null % 0",
        "{}.a % 2",
    ] {
        assert_eq!(text(expression), "null", "{expression}");
    }
    for expression in [
        "\"7\" % 2",
        "7 % \"2\"",
        "true % 2",
        "[1] % 1",
        "null % \"a\"",
    ] {
        assert_eq!(
            run(expression),
            Err(ExecutionError::ExpectedNumber),
            "{expression}"
        );
    }
}

#[test]
fn it_binds_as_a_multiplication_does() {
    for (expression, wanted) in [
        ("1 + 7 % 4", "4"),
        ("7 % 4 + 1", "4"),
        ("2 * 7 % 4", "2"),
        ("7 % 4 * 2", "6"),
        ("20 % 7 % 4", "2"),
        ("20 % (7 % 4)", "2"),
        ("-7 % 4", "-3"),
        ("7%4", "3"),
        ("5 % 2 == 1 AND 4 % 2 == 0", "true"),
        ("1 IN [3 % 2]", "true"),
    ] {
        assert_eq!(text(expression), wanted, "{expression}");
    }
}

#[test]
fn it_filters_and_groups_rows() {
    let rows = (0..10).map(|n| json!({ "n": n })).collect();
    let data = InMemoryDataset::new().with_collection("c", rows);
    let answer = |query: &str| parse_and_execute(query, &data, &HashMap::new()).unwrap();
    assert_eq!(
        answer("FOR d IN c FILTER d.n % 4 == 1 SORT d.n RETURN d.n"),
        [json!(1), json!(5), json!(9)]
    );
    assert_eq!(
        answer("FOR d IN c COLLECT k = d.n % 3 WITH COUNT INTO n SORT k RETURN [k, n]"),
        [json!([0, 4]), json!([1, 3]), json!([2, 3])]
    );
}

#[test]
fn an_operand_missing_after_it_is_a_syntax_error() {
    for query in [
        "RETURN 7 %",
        "RETURN % 7",
        "RETURN 7 %% 2",
        "RETURN 7 % % 2",
    ] {
        assert!(parse_and_plan(query).is_err(), "{query}");
    }
}
