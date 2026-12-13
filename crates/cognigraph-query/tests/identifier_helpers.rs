//! `IS_SAME_COLLECTION` and `PARSE_IDENTIFIER` share one definition of a
//! document identifier: a non-empty collection, `/`, and a non-empty key that
//! may itself contain `/`. Anything else is not an identifier and both
//! helpers return null for it.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn eval(expression: &str, arg: Value) -> Value {
    let binds = HashMap::from([("arg".to_string(), arg)]);
    let mut rows = parse_and_execute(
        &format!("RETURN {expression}"),
        &InMemoryDataset::new(),
        &binds,
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    rows.remove(0)
}

fn same(collection: &str, arg: Value) -> Value {
    eval(&format!("IS_SAME_COLLECTION({collection:?}, @arg)"), arg)
}

fn parse(arg: Value) -> Value {
    eval("PARSE_IDENTIFIER(@arg)", arg)
}

/// Strings and documents with these `_id`s are not identifiers.
const NOT_IDENTIFIERS: [&str; 5] = ["c/", "/a", "/", "", "ca"];

#[test]
fn non_identifier_strings_give_null_in_both_helpers() {
    for id in NOT_IDENTIFIERS {
        assert_eq!(parse(json!(id)), Value::Null, "PARSE_IDENTIFIER({id:?})");
        for collection in ["c", "", "ca"] {
            assert_eq!(
                same(collection, json!(id)),
                Value::Null,
                "IS_SAME_COLLECTION({collection:?}, {id:?})"
            );
        }
    }
}

#[test]
fn documents_with_non_identifier_ids_give_null_in_both_helpers() {
    for id in NOT_IDENTIFIERS {
        let document = json!({ "_id": id, "_key": "a" });
        assert_eq!(parse(document.clone()), Value::Null, "_id {id:?}");
        assert_eq!(same("c", document), Value::Null, "_id {id:?}");
    }
    for document in [json!({ "_key": "a" }), json!({ "_id": 7 }), json!({})] {
        assert_eq!(parse(document.clone()), Value::Null, "{document}");
        assert_eq!(same("c", document.clone()), Value::Null, "{document}");
    }
}

#[test]
fn other_kinds_give_null_in_both_helpers() {
    for arg in [json!(null), json!(42), json!(true), json!(["c/a"])] {
        assert_eq!(parse(arg.clone()), Value::Null, "{arg}");
        assert_eq!(same("c", arg.clone()), Value::Null, "{arg}");
    }
}

#[test]
fn identifiers_split_once_from_the_left() {
    for (id, collection, key) in [
        ("c/a", "c", "a"),
        ("c/a/b", "c", "a/b"),
        ("c//", "c", "/"),
        ("c/a/", "c", "a/"),
    ] {
        assert_eq!(
            parse(json!(id)),
            json!({ "collection": collection, "key": key }),
            "PARSE_IDENTIFIER({id:?})"
        );
        assert_eq!(
            parse(json!({ "_id": id })),
            json!({ "collection": collection, "key": key })
        );
        assert_eq!(same(collection, json!(id)), json!(true), "{id:?}");
        assert_eq!(same(collection, json!({ "_id": id })), json!(true));
        assert_eq!(same("other", json!(id)), json!(false), "{id:?}");
        assert_eq!(same("", json!(id)), json!(false), "{id:?}");
        assert_eq!(same(key, json!(id)), json!(key == collection));
    }
}

#[test]
fn a_non_string_collection_argument_gives_null() {
    let binds = HashMap::new();
    let rows = parse_and_execute(
        r#"RETURN [IS_SAME_COLLECTION(null, "c/a"), IS_SAME_COLLECTION(1, "c/a")]"#,
        &InMemoryDataset::new(),
        &binds,
    )
    .unwrap();
    assert_eq!(rows, vec![json!([null, null])]);
}

#[test]
fn both_helpers_agree_on_every_case() {
    let cases = NOT_IDENTIFIERS
        .iter()
        .chain(["c/a", "c/a/b", "c//", "x/y"].iter())
        .map(|id| json!(id));
    for arg in cases {
        let parsed = parse(arg.clone());
        let same_c = same("c", arg.clone());
        if parsed.is_null() {
            assert_eq!(same_c, Value::Null, "{arg}");
        } else {
            assert_eq!(same_c, json!(parsed["collection"] == "c"), "{arg}");
        }
    }
}
