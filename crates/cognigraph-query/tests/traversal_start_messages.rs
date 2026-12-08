//! A traversal start that cannot be an id is refused with a message that names
//! the start and what it got, never as an identifier the query did not write.

use std::collections::HashMap;

use cognigraph_query::{
    ExecutionError, InMemoryDataset, ValidationError, parse_and_execute, parse_query,
    validate_query,
};
use serde_json::{Value, json};

const DOCUMENT_IN_START: &str = "DOCUMENT() is not supported in a traversal start that reads \
     no variable: pass the start id, or bind the document with LET and start from that variable";

fn validation_error(source: &str) -> ValidationError {
    validate_query(&parse_query(source).unwrap()).unwrap_err()
}

fn validates(source: &str) {
    validate_query(&parse_query(source).unwrap())
        .unwrap_or_else(|error| panic!("{source}: {error}"));
}

#[test]
fn an_uncorrelated_start_calling_document_is_refused_at_validation() {
    for source in [
        r#"FOR o IN 1..1 OUTBOUND DOCUMENT("growers/g1")._id manages RETURN o._key"#,
        r#"FOR o IN 1..1 OUTBOUND DOCUMENT(@id)._id manages RETURN o._key"#,
        r#"FOR o IN 1..1 OUTBOUND CONCAT("", document("growers/g1")._id) manages RETURN o"#,
        r#"FOR g IN growers FOR o IN 1..1 OUTBOUND DOCUMENT("growers/g1")._id manages RETURN o"#,
    ] {
        let error = validation_error(source);
        assert_eq!(error.to_string(), DOCUMENT_IN_START, "{source}");
    }
}

#[test]
fn a_correlated_start_may_call_document() {
    validates(r#"FOR g IN growers FOR o IN 1..1 OUTBOUND DOCUMENT(g.owner)._id manages RETURN o"#);
    validates(
        r#"LET g = DOCUMENT("growers/g1") FOR o IN 1..1 OUTBOUND g._id manages RETURN o._key"#,
    );
}

#[test]
fn a_literal_start_that_is_not_a_string_names_the_start() {
    for (literal, got) in [
        ("42", "a number"),
        ("-1", "a number"),
        ("true", "a boolean"),
        ("null", "null"),
        ("[\"a/1\"]", "an array"),
        ("{id: \"a/1\"}", "an object"),
    ] {
        let source = format!("FOR o IN 1..1 OUTBOUND {literal} manages RETURN o");
        let error = validation_error(&source);
        assert_eq!(
            error.to_string(),
            format!("traversal start must be a document id string, got {got}"),
            "{source}"
        );
    }
}

#[test]
fn a_bound_start_that_is_not_a_string_names_the_start_at_execution() {
    let mut dataset = InMemoryDataset::new();
    dataset.insert_collection("manages".to_string(), Vec::new());
    for (value, got) in [
        (json!(42), "a number"),
        (json!(false), "a boolean"),
        (Value::Null, "null"),
        (json!(["a/1"]), "an array"),
        (json!({"id": "a/1"}), "an object"),
    ] {
        let binds = HashMap::from([("start".to_string(), value.clone())]);
        let error = parse_and_execute(
            "FOR o IN 1..1 OUTBOUND @start manages RETURN o",
            &dataset,
            &binds,
        )
        .unwrap_err();
        assert_eq!(
            error,
            ExecutionError::TraversalStartNotId(got.to_string()),
            "{value}"
        );
        assert_eq!(
            error.to_string(),
            format!("traversal start must be a document id string, got {got}")
        );
    }
}
