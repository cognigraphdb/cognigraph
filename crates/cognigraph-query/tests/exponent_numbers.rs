//! A number may be written with an exponent, as JSON writes it and as a query
//! answers it. It is a double, also when it is a whole number.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_query};
use serde_json::{Value, json};

fn run(query: &str) -> Vec<Value> {
    let rows = vec![
        json!({"_key": "a", "p": 1e-7}),
        json!({"_key": "b", "p": 1500}),
    ];
    let data = InMemoryDataset::new().with_collection("items", rows);
    parse_and_execute(query, &data, &HashMap::new()).unwrap_or_else(|e| panic!("{query}: {e:?}"))
}

#[test]
fn a_number_reads_as_json_reads_it() {
    for number in [
        "1e-7",
        "1.5E3",
        "1e+3",
        "1e3",
        "-2e-3",
        "-1E0",
        "0e5",
        "-0e0",
        "1E+07",
        "1e007",
        "5e-324",
        "4.9406564584124654e-324",
        "1.7976931348623157e308",
        "2.2250738585072014E-308",
        "1e22",
        "1e23",
        "9007199254740993e0",
        "18446744073709551616e0",
        "0.1e1",
        "123456789012345678e-17",
        "1e-400",
    ] {
        let expected: Value = serde_json::from_str(number).unwrap();
        assert!(expected.is_f64(), "{number}");
        // The text tells a double from an integer, and -0.0 from 0.0.
        let read = |query: &str| run(query)[0].to_string();
        assert_eq!(read(&format!("RETURN {number}")), expected.to_string());
        assert_eq!(
            read(&format!("RETURN [1, {number}]")),
            format!("[1,{expected}]")
        );
    }
}

#[test]
fn a_double_a_query_answers_can_be_read_again() {
    let mut bits = 0x9e37_79b9_7f4a_7c15_u64;
    let doubles = std::iter::from_fn(|| {
        bits ^= bits << 13;
        bits ^= bits >> 7;
        bits ^= bits << 17;
        Some(f64::from_bits(bits))
    });
    for double in doubles.filter(|double| double.is_finite()).take(2_000) {
        let answered = json!(double).to_string();
        assert_eq!(
            run(&format!("RETURN {answered}")),
            [json!(double)],
            "{answered}"
        );
    }
}

#[test]
fn it_stands_wherever_a_number_does() {
    for (query, expected) in [
        ("RETURN 1e3 + 1", json!(1001.0)),
        ("RETURN 2-1e0", json!(1.0)),
        ("RETURN -1e3", json!(-1000.0)),
        ("RETURN 1e3 == 1000", json!(true)),
        ("RETURN 1e3>=1e+3", json!(true)),
        (
            "RETURN { a: 1e1, b: [1E1] }",
            json!({"a": 10.0, "b": [10.0]}),
        ),
        ("RETURN ROUND(1.5e1)", json!(15.0)),
        ("RETURN true ? 1e1 : 2e1", json!(10.0)),
        ("RETURN 1e1 IN [10]", json!(true)),
        ("RETURN [7, 8][1e0]", json!(8)),
    ] {
        assert_eq!(run(query), [expected], "{query}");
    }
    for filter in ["d.p == 1e-7", "d.p < 1e-6", "d.p IN [1e-7]", "1E-7 == d.p"] {
        let query = format!("FOR d IN items FILTER {filter} RETURN d._key");
        assert_eq!(run(&query), ["a"], "{query}");
    }
    let query = "FOR d IN items FILTER d.p == 1.5e3 RETURN d._key";
    assert_eq!(run(query), ["b"]);
}

#[test]
fn a_number_no_double_holds_is_refused() {
    for number in ["1e400", "-1e400", "1.8e308", "1e99999999999999999999"] {
        let error = parse_query(&format!("RETURN {number}")).unwrap_err();
        let message = error.to_string();
        // The sign is an operator.
        let digits = number.trim_start_matches('-');
        let told = format!("number out of range: {digits}");
        assert!(message.contains(&told), "{message}");
    }
}

#[test]
fn an_exponent_without_digits_is_no_number() {
    for (query, found) in [
        ("RETURN 1e", "unexpected `e`"),
        ("RETURN 1e+", "unexpected `e`"),
        ("RETURN 1ex", "unexpected `ex`"),
        ("RETURN 1 e3", "unexpected `e3`"),
        ("RETURN 1e3e3", "unexpected `e3`"),
        ("RETURN 1e3x", "unexpected `x`"),
        ("RETURN 1e1.5", "unexpected `5`"),
        // Where only whole numbers go, an exponent does not.
        ("FOR d IN items LIMIT 1e1 RETURN d", "unexpected `e1`"),
        (
            "FOR v IN 1..2e1 OUTBOUND \"a/1\" e RETURN v",
            "unexpected `e1`",
        ),
        ("FOR d IN items RETURN d.1e3", "unexpected `1e3`"),
    ] {
        let message = parse_query(query).unwrap_err().to_string();
        assert!(message.contains(found), "{query}: {message}");
    }
}
