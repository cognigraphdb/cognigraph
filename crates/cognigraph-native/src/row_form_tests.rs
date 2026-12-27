//! The short way to a read's form gives what the long one gives: parse the row
//! and take the vector out.

use std::cell::Cell;

use cognigraph_core::{IndexDef, IndexType, json_text_len, split_vector};
use serde_json::{Value, json};

use super::{Form, cut_vector, parse_read_sized};
use crate::storage::parse_stored;

thread_local! {
    /// How many bytes of rows were passed to tell whose field a vector is.
    pub(super) static PASSED: Cell<usize> = const { Cell::new(0) };
}

/// Rows with a vector of their own that can be cut out.
fn plain_rows() -> Vec<Value> {
    vec![
        json!({"_key": "a", "embedding": [0.5, -1.25, 3], "zone": 1}),
        json!({"embedding": [1]}),
        json!({"_key": "empty", "embedding": []}),
        json!({"_key": "far", "embedding": [1e-300, 1.7976931348623157e308, -0.0, u64::MAX, i64::MIN]}),
        // The marker of a read that was written back.
        json!({"_vector": {"dimension": 99}, "embedding": [1, 2]}),
        // The same text further in, and in strings, on both sides.
        json!({"a": {"embedding": [7, 7, 7]}, "embedding": [1, 2], "z": {"embedding": [8]}}),
        json!({"a": [{"b": [{"embedding": [7]}]}], "embedding": [1, 2]}),
        json!({"a": "\"embedding\":[1]", "embedding": [1, 2], "z": "}{][\"embedding\":[1]"}),
        json!({"a": "ends with a backslash \\", "embedding": [1, 2]}),
        json!({"a": "\\\"", "b": "\\\\", "embedding": [1, 2]}),
        json!({"\"embedding": [5], "a\"embedding": [6], "embedding": [1, 2]}),
        json!({"a": "żółć 🦀 \u{0} \n", "embedding": [1, 2], "ż": "ó"}),
        json!({"a": {"b": {}}, "c": [[], {}], "embedding": [1, 2]}),
    ]
}

/// Rows that have to be parsed whole.
fn other_rows() -> Vec<Value> {
    vec![
        json!({"_key": "none", "n": 1}),
        json!({"_key": "marker", "_vector": {"dimension": 4}}),
        json!({"embedding": null}),
        json!({"embedding": "text ] here"}),
        json!({"embedding": {"embedding": [1, 2]}}),
        json!({"embedding": [null, 1]}),
        json!({"embedding": [true, 1]}),
        json!({"embedding": ["1", 2]}),
        json!({"embedding": ["]", 2]}),
        json!({"embedding": [[1, 2], [3]]}),
        json!({"embedding": [1, {"embedding": [2]}]}),
        json!({"nested": {"embedding": [1, 2]}}),
        json!({"\"embedding": [1, 2]}),
        json!({"embeddings": [1, 2], "my_embedding": [3]}),
        json!({}),
        json!([1, 2]),
        json!("\"embedding\":[1]"),
    ]
}

fn assert_same(text: &str) {
    let whole = split_vector(parse_stored("c\0k", text).unwrap()).0;
    let (doc, size) = parse_read_sized("c\0k", text).unwrap();
    assert_eq!(doc, whole, "{text}");
    assert_eq!(size, json_text_len(&whole), "{text}");
    assert_eq!(Form::Read.parse("c\0k", text).unwrap(), whole, "{text}");
}

#[test]
fn a_row_reads_the_same_as_one_that_is_parsed_whole() {
    for row in plain_rows().into_iter().chain(other_rows()) {
        assert_same(&serde_json::to_string(&row).unwrap());
    }
}

/// Each vector in an object of the row is a place to look at. When the row is
/// read from its beginning for each, a few megabytes take minutes.
#[test]
fn many_vectors_further_in_are_passed_in_one_go() {
    let chunks = vec![json!({"embedding": [1, 2, 3], "text": "\"embedding\":[1]"}); 1_000];
    for row in [
        json!({"chunks": chunks, "embedding": [1, 2], "z": 1}),
        json!({"chunks": chunks}),
    ] {
        let text = serde_json::to_string(&row).unwrap();
        PASSED.set(0);
        let cut = cut_vector(&text);
        assert_eq!(cut.is_some(), row.get("embedding").is_some());
        let passed = PASSED.get();
        assert!(passed > text.len() / 2 && passed <= text.len(), "{passed}");
        assert_same(&text);
    }
}

#[test]
fn only_a_flat_array_of_numbers_of_the_row_itself_is_cut_out() {
    for row in plain_rows() {
        let text = serde_json::to_string(&row).unwrap();
        let (rest, dimension) = cut_vector(&text).unwrap_or_else(|| panic!("{text}"));
        let mut expected = row.clone();
        let vector = expected["embedding"].take();
        assert_eq!(dimension, vector.as_array().unwrap().len(), "{text}");
        assert_eq!(serde_json::from_str::<Value>(&rest).unwrap(), expected);
    }
    for row in other_rows() {
        let text = serde_json::to_string(&row).unwrap();
        assert_eq!(cut_vector(&text), None, "{text}");
    }
}

/// Rows are stored without spaces; text of another origin is parsed whole.
#[test]
fn text_with_spaces_reads_the_same() {
    for row in plain_rows().into_iter().chain(other_rows()) {
        let whole = split_vector(row.clone()).0;
        let text = serde_json::to_string_pretty(&row).unwrap();
        assert_eq!(Form::Read.parse("c\0k", &text).unwrap(), whole, "{text}");
    }
}

/// Every place where a row's text can end too early, and what follows it.
#[test]
fn a_damaged_row_is_refused_with_its_name() {
    let whole = r#"{"a":"x\"y","embedding":[0.5,1],"z":{"n":[1]}}"#;
    let cut_short = (0..whole.len()).map(|end| whole[..end].to_string());
    for text in cut_short.chain([format!("{whole}}}"), format!("{whole} 1")]) {
        let error = Form::Read.parse("c\0k", &text).unwrap_err().to_string();
        assert!(error.contains("stored document `c/k`"), "{text}: {error}");
    }
}

#[test]
fn an_index_over_the_vector_or_its_marker_needs_the_stored_row() {
    let over = |fields: &[&str]| IndexDef {
        fields: fields.iter().map(|field| field.to_string()).collect(),
        unique: false,
        sparse: false,
        index_type: IndexType::Persistent,
        name: None,
    };
    let (plain, near) = (over(&["a", "b.embedding"]), over(&["embeddings"]));
    assert_eq!(Form::for_indexes([]), Form::Read);
    assert_eq!(Form::for_indexes([&plain, &near]), Form::Read);
    for fields in [
        &["embedding"][..],
        &["a", "embedding"],
        &["embedding.0"],
        &["_vector.dimension"],
    ] {
        assert_eq!(Form::for_indexes([&plain, &over(fields)]), Form::Stored);
    }
}
