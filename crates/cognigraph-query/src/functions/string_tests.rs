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
