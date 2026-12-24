//! `NOT` at the start of a comparison covers the whole comparison, so
//! `NOT a IN b` is `NOT (a IN b)`, and `a NOT IN b` is another spelling of it.
//! `AND` and `OR` still bind looser. After an operator `NOT` applies to the
//! operand that follows it, as unary minus does.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, MAX_EXPRESSION_NESTING, parse_and_execute, parse_query};
use serde_json::{Value, json};

fn data() -> InMemoryDataset {
    InMemoryDataset::new().with_collection(
        "items",
        vec![
            json!({"_key": "a", "status": "active", "n": 1, "on": true}),
            json!({"_key": "b", "status": "closed", "n": 2, "on": false}),
            json!({"_key": "c", "n": 3}),
        ],
    )
}

fn keys(filter: &str) -> Vec<Value> {
    let query = format!("FOR d IN items FILTER {filter} SORT d._key RETURN d._key");
    parse_and_execute(&query, &data(), &HashMap::new()).unwrap_or_else(|e| panic!("{query}: {e:?}"))
}

/// The filter's tree, to compare two spellings.
fn tree(filter: &str) -> String {
    let query = format!("FOR d IN items FILTER {filter} RETURN d");
    let parsed = parse_query(&query).unwrap_or_else(|e| panic!("{query}: {e}"));
    serde_json::to_string(&parsed.filters()).unwrap()
}

#[test]
fn a_leading_not_covers_the_whole_comparison() {
    for (written, meant) in [
        (
            r#"NOT d.status IN ["active"]"#,
            r#"NOT (d.status IN ["active"])"#,
        ),
        (
            r#"NOT d.status == "active""#,
            r#"NOT (d.status == "active")"#,
        ),
        (
            r#"NOT d.status != "active""#,
            r#"NOT (d.status != "active")"#,
        ),
        ("NOT d.n < 2", "NOT (d.n < 2)"),
        ("NOT d.n <= 2", "NOT (d.n <= 2)"),
        ("NOT d.n > 2", "NOT (d.n > 2)"),
        ("NOT d.n >= 2", "NOT (d.n >= 2)"),
        ("NOT d.n + 1 == 2", "NOT ((d.n + 1) == 2)"),
        ("not not d.n == 2", "NOT (NOT (d.n == 2))"),
        (
            r#"d.status NOT IN ["active"]"#,
            r#"NOT (d.status IN ["active"])"#,
        ),
        (
            r#"d.status not in ["active"]"#,
            r#"NOT (d.status IN ["active"])"#,
        ),
        ("d.n + 1 NOT IN [2]", "NOT ((d.n + 1) IN [2])"),
        (
            r#"NOT d.status NOT IN ["active"]"#,
            r#"NOT (NOT (d.status IN ["active"]))"#,
        ),
        // AND and OR bind looser.
        ("NOT d.n == 1 AND d.on", "(NOT (d.n == 1)) AND d.on"),
        (
            "d.on AND NOT d.n == 1 OR d.on",
            "(d.on AND (NOT (d.n == 1))) OR d.on",
        ),
        (
            "d.n NOT IN [1] AND d.n NOT IN [2]",
            "(NOT (d.n IN [1])) AND (NOT (d.n IN [2]))",
        ),
        (
            "NOT d.n == 1 ? d.on : true",
            "(NOT (d.n == 1)) ? d.on : true",
        ),
    ] {
        assert_eq!(tree(written), tree(meant), "{written}");
    }
}

#[test]
fn a_negated_comparison_selects_the_other_rows() {
    let all = [json!("a"), json!("b"), json!("c")];
    for (filter, expected) in [
        // The field is a string on two documents and missing on the third.
        (r#"NOT d.status IN ["active"]"#, &all[1..]),
        (r#"d.status NOT IN ["active"]"#, &all[1..]),
        (r#"NOT d.status == "active""#, &all[1..]),
        (r#"NOT d.missing IN ["active"]"#, &all[..]),
        (r#"d.missing NOT IN ["active"]"#, &all[..]),
        ("d.missing NOT IN [null]", &all[..0]),
        // Nothing is in a list that is not one.
        ("d.n NOT IN d.missing", &all[..]),
        ("NOT d.n > 1", &all[..1]),
    ] {
        assert_eq!(keys(filter), expected, "{filter}");
    }
}

#[test]
fn not_before_an_operand_keeps_its_meaning() {
    for (written, meant) in [
        ("NOT d.on", "NOT (d.on)"),
        ("NOT HAS(d, \"on\")", "NOT (HAS(d, \"on\"))"),
        ("NOT NOT d.on", "NOT (NOT (d.on))"),
        ("NOT (d.on) == true", "NOT ((d.on) == true)"),
        // After an operator it is the operand's.
        ("d.on == NOT d.on", "d.on == (NOT (d.on))"),
        ("true != not d.on", "true != (NOT (d.on))"),
    ] {
        assert_eq!(tree(written), tree(meant), "{written}");
    }
    assert_eq!(keys("NOT d.on"), [json!("b"), json!("c")]);
    // `not` and `in` are only words after a dot or in a name.
    assert_eq!(keys("d.not == null AND d.nothing == null"), keys("true"));
}

#[test]
fn a_mutation_operand_still_ends_at_the_collection_separator() {
    let query = parse_query(r#"FOR d IN items REMOVE d._key IN items"#).unwrap();
    assert!(query.mutation.is_some());
    assert!(parse_query(r#"FOR d IN items REMOVE d._key NOT IN items"#).is_err());
}

#[test]
fn a_chained_comparison_is_still_refused() {
    for filter in [
        "NOT d.a == d.b == d.c",
        "d.a NOT IN d.b NOT IN d.c",
        "d.a NOT IN d.b == d.c",
        "d.a NOT d.b",
        "d.a NOT == d.b",
        "d.a IN NOT",
        "d.a == NOT",
        "NOT",
    ] {
        let query = format!("FOR d IN items FILTER {filter} RETURN d");
        assert!(parse_query(&query).is_err(), "{query}");
    }
    // At the end of the text too, where nothing after it can be blamed.
    for query in [
        "RETURN NOT",
        "RETURN 1 == NOT",
        "RETURN [NOT]",
        "RETURN -NOT",
    ] {
        assert!(parse_query(query).is_err(), "{query}");
    }
}

#[test]
fn repeated_not_is_bounded_like_any_nesting() {
    let deepest = "NOT ".repeat(MAX_EXPRESSION_NESTING);
    assert!(parse_query(&format!("RETURN {deepest}true")).is_ok());
    let too_deep = "NOT ".repeat(MAX_EXPRESSION_NESTING + 1);
    let error = parse_query(&format!("RETURN {too_deep}true")).unwrap_err();
    assert!(error.message.contains("nesting"), "{error}");
}
