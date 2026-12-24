//! `BYTE_SPAN` cuts a string at UTF-8 byte offsets, the way construction
//! stores where the evidence of a fact is, and `BYTE_LENGTH` counts them.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_query, validate_query};
use serde_json::{Value, json};

/// Letters of one, two, three and four bytes, and an accent of its own.
const MIXED: &str = "aé漢😀e\u{301}z";

fn run(expression: &str, binds: Value) -> Value {
    let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
    let rows = parse_and_execute(
        &format!("RETURN {expression}"),
        &InMemoryDataset::new(),
        &binds,
    );
    let mut rows = rows.unwrap_or_else(|e| panic!("{expression}: {e}"));
    assert_eq!(rows.len(), 1, "{expression}");
    rows.remove(0)
}

#[test]
fn a_span_is_cut_where_its_bytes_are() {
    let text = "Zoë Müller is chief medical officer of the group";
    let span = |args: &str| run(&format!("BYTE_SPAN(@text, {args})"), json!({"text": text}));
    assert_eq!(span("16, 37"), "chief medical officer");
    // Characters are not bytes.
    assert_eq!(
        run("SUBSTRING(@text, 16, 21)", json!({"text": text})),
        "ief medical officer o"
    );
    assert_eq!(span("0, 0"), "");
    assert_eq!(span("0, BYTE_LENGTH(@text)"), text);
    assert_eq!(run("byte_span(@text, 0, 4)", json!({"text": text})), "Zoë");
}

/// Every pair of offsets, also beyond the end: the text between them, or null
/// when either is not between two characters or they are the wrong way round.
#[test]
fn every_span_is_the_text_between_or_null() {
    let mut cut = 0;
    for start in 0..=MIXED.len() + 2 {
        for end in 0..=MIXED.len() + 2 {
            let wanted = MIXED.get(start..end).map_or(Value::Null, Value::from);
            cut += usize::from(!wanted.is_null());
            let binds = json!({"text": MIXED, "start": start, "end": end});
            assert_eq!(
                run("BYTE_SPAN(@text, @start, @end)", binds),
                wanted,
                "{start}..{end}"
            );
        }
    }
    // Seven characters have eight places between them: 8 * 9 / 2 pairs.
    assert_eq!(cut, 36);
}

#[test]
fn the_context_is_counted_in_characters_and_ends_with_the_text() {
    let letters: Vec<(usize, char)> = MIXED.char_indices().collect();
    let place = |index: usize| letters.get(index).map_or(MIXED.len(), |(at, _)| *at);
    for first in 0..=letters.len() {
        for last in first..=letters.len() {
            for left in 0..=letters.len() + 1 {
                for right in 0..=letters.len() + 1 {
                    let from = first.saturating_sub(left);
                    let to = (last + right).min(letters.len());
                    let wanted: String = letters[from..to].iter().map(|(_, c)| c).collect();
                    let binds = json!({"text": MIXED, "start": place(first), "end": place(last),
                        "left": left, "right": right});
                    assert_eq!(
                        run("BYTE_SPAN(@text, @start, @end, @left, @right)", binds),
                        json!(wanted),
                        "{first}..{last} with {left} and {right}"
                    );
                }
            }
        }
    }
    // One number is for both sides.
    let around = |args: &str| run(&format!("BYTE_SPAN(@text, {args})"), json!({"text": MIXED}));
    assert_eq!(around("3, 6, 1"), "é漢😀");
    assert_eq!(around("3, 6, 0"), "漢");
    assert_eq!(around("3, 6, 0, 2"), "漢😀e");
    assert_eq!(around("3, 6, 18446744073709551615"), MIXED);
    assert_eq!(
        around("3, 6, 1000000000000000000000000000000.0, 1000000000000000000000000000000.0"),
        MIXED
    );
    // A span that is none has no context either.
    assert_eq!(around("2, 6, 5"), Value::Null);
}

#[test]
fn an_argument_of_another_kind_gives_null() {
    let text = json!({"text": MIXED});
    for expression in [
        "BYTE_SPAN(null, 0, 1)",
        "BYTE_SPAN(12345, 0, 1)",
        "BYTE_SPAN([@text], 0, 1)",
        "BYTE_SPAN(@text, null, 1)",
        "BYTE_SPAN(@text, 0, null)",
        "BYTE_SPAN(@text, \"0\", 1)",
        "BYTE_SPAN(@text, 0, true)",
        "BYTE_SPAN(@text, -1, 1)",
        "BYTE_SPAN(@text, 0, -1)",
        "BYTE_SPAN(@text, -1.0, 1)",
        "BYTE_SPAN(@text, 0, 1, -1.0)",
        "BYTE_SPAN(@text, 0.5, 1)",
        "BYTE_SPAN(@text, 0, 1.5)",
        "BYTE_SPAN(@text, 0, 18446744073709551615)",
        "BYTE_SPAN(@text, 18446744073709551615, 18446744073709551615)",
        "BYTE_SPAN(@text, 0, 1000000000000000000000000000000.0)",
        "BYTE_SPAN(@text, 0, 1, null)",
        "BYTE_SPAN(@text, 0, 1, -1)",
        "BYTE_SPAN(@text, 0, 1, 1.5)",
        "BYTE_SPAN(@text, 0, 1, 1, null)",
        "BYTE_SPAN(@text, 0, 1, 1, \"2\")",
        "BYTE_SPAN(@text, 0, 1, 1, -2)",
        "BYTE_LENGTH([@text])",
    ] {
        let binds = if expression.contains("@text") {
            text.clone()
        } else {
            json!({})
        };
        assert_eq!(run(expression, binds), Value::Null, "{expression}");
    }
    // A whole number is one however it is written.
    assert_eq!(run("BYTE_SPAN(@text, 1.0, 3.0, 1.0)", text), "aé漢");
}

#[test]
fn the_length_in_bytes_is_that_of_the_stored_text() {
    for text in ["", "a", "é", "漢", "😀", "e\u{301}", MIXED] {
        let binds = json!({"text": text});
        assert_eq!(
            run("BYTE_LENGTH(@text)", binds),
            json!(text.len()),
            "{text}"
        );
    }
    for other in ["null", "5", "true", "[\"a\"]", "{ a: 1 }"] {
        assert_eq!(
            run(&format!("BYTE_LENGTH({other})"), json!({})),
            Value::Null
        );
    }
}

#[test]
fn the_number_of_arguments_is_checked_before_the_run() {
    for (call, takes) in [
        ("BYTE_SPAN(\"a\", 0)", "3..5"),
        ("BYTE_SPAN(\"a\", 0, 1, 2, 3, 4)", "3..5"),
        ("BYTE_LENGTH()", "1"),
        ("BYTE_LENGTH(\"a\", 1)", "1"),
    ] {
        let query = parse_query(&format!("RETURN {call}")).unwrap();
        let refused = validate_query(&query).unwrap_err().to_string();
        assert!(refused.contains(takes), "{call}: {refused}");
    }
}
