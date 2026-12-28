use serde_json::json;

use super::*;

#[test]
fn joined_text_stops_before_it_is_too_long() {
    let separator = json!("-".repeat(100));
    let joined = |limit| fn_concat_separator(&[separator.clone(), json!(["", "", "ab"])], limit);
    assert_eq!(joined(201), None);
    assert_eq!(joined(202).unwrap().as_str().unwrap().len(), 202);
    // What is left out takes no room.
    let nothing = json!([null, null, null]);
    assert_eq!(
        fn_concat_separator(&[separator, nothing], 0),
        Some(json!(""))
    );
}

#[test]
fn a_split_stops_before_a_list_that_is_too_large() {
    let split =
        |text: &str, separator: &str, limit| fn_split(&[json!(text), json!(separator)], limit);
    // 48 bytes for each text of the list, and what stands in it.
    for (text, separator, pieces, characters) in [
        ("ab, , c", ", ", json!(["ab", "", "c"]), 3),
        // The second pair of the three would begin inside the first.
        ("aaa", "aa", json!(["", "a"]), 1),
        ("éaé", "a", json!(["é", "é"]), 4),
        ("ab", "x", json!(["ab"]), 2),
        ("", "x", json!([""]), 0),
    ] {
        let bytes = pieces.as_array().unwrap().len() as u64 * 48 + characters;
        assert_eq!(split(text, separator, bytes - 1), None, "{text}");
        assert_eq!(split(text, separator, bytes), Some(pieces), "{text}");
    }
    // Where there is no list nothing has to fit.
    assert_eq!(split("ab", "", 0), Some(Value::Null));
    assert_eq!(fn_split(&[json!(1), json!("a")], 0), Some(Value::Null));
    assert_eq!(fn_split(&[json!("a"), Value::Null], 0), Some(Value::Null));
}
