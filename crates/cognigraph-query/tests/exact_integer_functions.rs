//! An integer stays the integer it is through `ABS`, `FLOOR`, `CEIL`,
//! `ROUND` and `TO_NUMBER`, a string of digits included, over the whole
//! signed and unsigned 64-bit range. Doubles, and what is not a number,
//! answer as before.

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

/// The answer of `RETURN <expression>` as JSON text, which tells `5` from
/// `5.0` and keeps every digit.
fn text(expression: &str) -> String {
    text_over(&InMemoryDataset::new(), &format!("RETURN {expression}"))
}

fn text_over(data: &InMemoryDataset, query: &str) -> String {
    let rows: Vec<Value> = parse_and_execute(query, data, &Default::default())
        .unwrap_or_else(|e| panic!("{query}: {e}"));
    assert_eq!(rows.len(), 1, "{query}");
    serde_json::to_string(&rows[0]).unwrap()
}

/// Either side of 2^53, the ends of both 64-bit kinds, and small ones.
const INTEGERS: [&str; 13] = [
    "0",
    "5",
    "-5",
    "9007199254740991",
    "9007199254740992",
    "9007199254740993",
    "-9007199254740993",
    "9223372036854775807",
    "9223372036854775808",
    "-9223372036854775807",
    "-9223372036854775808",
    "18446744073709551614",
    "18446744073709551615",
];

#[test]
fn an_integer_comes_back_as_itself() {
    for n in INTEGERS {
        for function in ["FLOOR", "CEIL", "ROUND", "TO_NUMBER"] {
            assert_eq!(text(&format!("{function}({n})")), n, "{function}({n})");
        }
        assert_eq!(text(&format!("ABS({n})")), n.trim_start_matches('-'));
        assert_eq!(text(&format!("TO_NUMBER(TO_STRING({n}))")), n);
        assert_eq!(text(&format!("TO_NUMBER(\"{n}\") == {n}")), "true");
        // The same from a stored document.
        let number: Value = serde_json::from_str(n).unwrap();
        let data = InMemoryDataset::new().with_collection("c", vec![json!({"n": number})]);
        let query = "FOR d IN c RETURN \
                     [FLOOR(d.n), CEIL(d.n), ROUND(d.n), TO_NUMBER(TO_STRING(d.n)), ABS(d.n)]";
        let magnitude = n.trim_start_matches('-');
        assert_eq!(
            text_over(&data, query),
            format!("[{n},{n},{n},{n},{magnitude}]")
        );
    }
}

#[test]
fn a_string_of_digits_is_an_integer_like_the_literal() {
    for (string, expected) in [
        ("42", "42"),
        (" 42 ", "42"),
        ("+42", "42"),
        ("007", "7"),
        ("-0", "0"),
        // Past 64 bits it is the nearest double, as a literal is.
        ("18446744073709551616", "1.8446744073709552e+19"),
        ("-9223372036854775809", "-9.223372036854776e+18"),
        // A fraction or an exponent makes a double.
        ("42.0", "42.0"),
        ("-0.0", "-0.0"),
        ("2.5", "2.5"),
        ("1e3", "1000.0"),
        ("9007199254740993.0", "9007199254740992.0"),
        // Not numbers.
        ("", "null"),
        (" ", "null"),
        ("-", "null"),
        ("5x", "null"),
        ("1 2", "null"),
        ("0x10", "null"),
        ("inf", "null"),
        ("NaN", "null"),
        ("1e999", "null"),
    ] {
        assert_eq!(
            text(&format!("TO_NUMBER(\"{string}\")")),
            expected,
            "{string:?}"
        );
    }
    // An exact number again takes part in exact arithmetic.
    assert_eq!(
        text("TO_NUMBER(\"9007199254740992\") + 1"),
        "9007199254740993"
    );
}

#[test]
fn doubles_and_wrong_types_answer_as_before() {
    for (expression, expected) in [
        ("ABS(-2.5)", "2.5"),
        ("ABS(-0.0)", "0.0"),
        ("FLOOR(-2.5)", "-3.0"),
        ("CEIL(-2.5)", "-2.0"),
        // Half away from zero.
        ("ROUND(-2.5)", "-3.0"),
        ("ROUND(2.5)", "3.0"),
        ("ROUND(-0.5)", "-1.0"),
        ("ROUND(0.4)", "0.0"),
        ("FLOOR(5.0)", "5.0"),
        ("TO_NUMBER(5.0)", "5.0"),
        ("TO_NUMBER(true)", "1"),
        ("TO_NUMBER(false)", "0"),
        ("TO_NUMBER(null)", "null"),
        ("TO_NUMBER([1])", "null"),
        ("ABS(\"5\")", "null"),
        ("FLOOR(null)", "null"),
        ("CEIL(true)", "null"),
        ("ROUND([1])", "null"),
    ] {
        assert_eq!(text(expression), expected, "{expression}");
    }
}
