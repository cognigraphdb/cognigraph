//! A collection entry whose `type` or `indexes` has a shape no export
//! writes is refused while the file is surveyed, before the first request,
//! even when the collections before it would fit earlier requests.

use std::io::Write;

use super::send_in_parts;

#[test]
fn a_malformed_entry_after_valid_ones_sends_nothing() {
    let good: String = (0..20)
        .map(|i| format!(r#""k{i}": {{"text": "{}"}}"#, "x".repeat(200)))
        .collect::<Vec<_>>()
        .join(",");
    for bad in [
        r#"{"type": "graph", "documents": {"a": {}}}"#,
        r#"{"type": null, "documents": {"a": {}}}"#,
        r#"{"type": 1, "documents": {}}"#,
        r#"{"indexes": {"fields": ["v"]}, "documents": {"a": {}}}"#,
        r#"{"indexes": null, "documents": {}}"#,
        r#"{"type": "document", "documents": null}"#,
        r#"{"documents": {"a": {"_key": "other"}}}"#,
        r#"{"documents": {"a": {"_id": "wrong/a"}}}"#,
        r#"{"documents": {"a": false}}"#,
    ] {
        let text = format!(
            r#"{{"collections": {{"good": {{"type": "document", "documents": {{{good}}}}}, "zbad": {bad}}}}}"#
        );
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(text.as_bytes()).unwrap();
        let mut sent = 0;
        let result = send_in_parts(Some(file.path()), 1_024, 1 << 20, |_, _| {
            sent += 1;
            Ok(())
        });
        let error = result.expect_err(bad);
        assert_eq!(sent, 0, "{bad}: {sent} requests were sent");
        assert!(error.contains("zbad"), "{bad}: {error}");
    }
}

#[test]
fn entries_that_leave_settings_out_are_sent() {
    let text = r#"{"collections": {"plain": {"documents": {"a": {}}}, "typed": {"type": "edge", "indexes": [], "documents": {}}}}"#;
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(text.as_bytes()).unwrap();
    let mut sent = 0;
    send_in_parts(Some(file.path()), 1_024, 1 << 20, |_, _| {
        sent += 1;
        Ok(())
    })
    .unwrap();
    assert!(sent > 0);
}
