//! The description of a record that does not parse says what is wrong with
//! its shape and quotes nothing the record holds.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{shape_problem, unparseable, unparseable_import};

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct Record {
    count: u32,
    kind: Kind,
    #[serde(default)]
    pair: Option<(u8, u8)>,
    #[serde(default)]
    inner: Option<Inner>,
    #[serde(default)]
    checked: Option<Checked>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Draft,
    Ingest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Inner {
    name: String,
}

/// Refuses every value with a message that quotes it.
#[derive(Debug, Deserialize)]
#[serde(try_from = "String")]
struct Checked;

impl TryFrom<String> for Checked {
    type Error = String;
    fn try_from(value: String) -> Result<Self, String> {
        Err(format!("`{value}` is not allowed"))
    }
}

fn problem(record: Value) -> String {
    shape_problem(&serde_json::from_value::<Record>(record).unwrap_err())
}

#[test]
fn names_of_the_record_type_are_kept() {
    assert_eq!(problem(json!({"kind": "draft"})), "missing field `count`");
    assert_eq!(
        problem(json!({"count": null, "kind": "draft"})),
        "invalid type: null, expected u32"
    );
    assert_eq!(
        problem(json!({"count": 1, "kind": "draft", "pair": [1]})),
        "invalid length 1, expected a tuple of size 2"
    );
}

#[test]
fn values_are_left_out() {
    for (record, expected) in [
        (
            json!({"count": "secret", "kind": "draft"}),
            "invalid type: string, expected u32",
        ),
        // Text that looks like the rest of the message.
        (
            json!({"count": "secret\", expected secret, `secret`", "kind": "draft"}),
            "invalid type: string, expected u32",
        ),
        (
            json!({"count": 4_111_111_111_111_111_u64, "kind": "draft"}),
            "invalid value: integer, expected u32",
        ),
        (
            json!({"count": 41.5, "kind": "draft"}),
            "invalid type: floating point, expected u32",
        ),
        (
            json!({"count": true, "kind": "draft"}),
            "invalid type: boolean, expected u32",
        ),
        (
            json!({"count": {"secret": 1}, "kind": "draft"}),
            "invalid type: map, expected u32",
        ),
        (
            json!({"count": 1, "kind": "secret`, expected `secret"}),
            "unknown variant, expected `draft` or `ingest`",
        ),
        (
            json!({"count": 1, "kind": "draft", "inner": {"secret": 1}}),
            "unknown field, expected `name`",
        ),
        (
            json!({"count": 1, "kind": "draft", "checked": "secret"}),
            "it does not have the expected form",
        ),
        (
            json!({"count": 1, "kind": "draft", "checked": "missing field `secret`"}),
            "it does not have the expected form",
        ),
    ] {
        assert_eq!(problem(record.clone()), expected, "{record}");
    }
}

#[test]
fn the_error_names_the_record() {
    let error = serde_json::from_value::<Record>(json!({"count": "secret"})).unwrap_err();
    assert_eq!(
        unparseable("_things", "k/1", error).to_string(),
        "Stored record cannot be read: stored record `_things/k/1` does not parse: \
         invalid type: string, expected u32"
    );
}

#[test]
fn the_error_names_the_document_of_a_snapshot() {
    let error = serde_json::from_value::<Record>(json!({"count": "secret"})).unwrap_err();
    assert_eq!(
        unparseable_import("_things", "k/1", error).to_string(),
        "Validation error: snapshot document `_things/k/1` does not parse: \
         invalid type: string, expected u32"
    );
}
