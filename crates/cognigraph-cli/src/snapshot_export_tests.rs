//! The copy keeps every byte, hashes exactly what it wrote, and refuses an
//! incomplete snapshot; a failing destination is named as the cause.

use sha2::{Digest, Sha256};

use super::copy_checked_snapshot;

const SNAPSHOT: &str =
    r#"{"collections":{"a":{"type":"document","documents":{"k":{"x":1.50}}}}}  "#;

#[test]
fn every_byte_is_kept_and_hashed() {
    let mut out = Vec::new();
    let digest = copy_checked_snapshot(SNAPSHOT.as_bytes(), &mut out).unwrap();
    assert_eq!(out, SNAPSHOT.as_bytes());
    assert_eq!(
        digest,
        <[u8; 32]>::from(Sha256::digest(SNAPSHOT.as_bytes()))
    );
}

#[test]
fn an_incomplete_snapshot_is_refused() {
    for body in [
        &SNAPSHOT[..30],
        "",
        "<html></html>",
        r#"{"results":[]}"#,
        r#"{"collections":[]}"#,
    ] {
        let error = copy_checked_snapshot(body.as_bytes(), &mut Vec::new()).unwrap_err();
        assert!(error.contains("not a complete snapshot"), "{body}: {error}");
    }
}

struct Full;

impl std::io::Write for Full {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("disk full"))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_failing_destination_is_named() {
    let error = copy_checked_snapshot(SNAPSHOT.as_bytes(), &mut Full).unwrap_err();
    assert!(error.starts_with("write snapshot: disk full"), "{error}");
}

/// Entries whose `type`, `indexes` or `documents` has a shape no export
/// writes, as the import refuses them.
const MALFORMED: [&str; 7] = [
    r#"{"type": "graph", "indexes": {}, "documents": {}}"#,
    r#"{"type": "graph", "documents": {"a": {}}}"#,
    r#"{"type": null, "documents": {"a": {}}}"#,
    r#"{"type": 1, "documents": {}}"#,
    r#"{"indexes": {"fields": ["v"]}, "documents": {"a": {}}}"#,
    r#"{"indexes": null, "documents": {}}"#,
    r#"{"documents": {"a": {}}, "type": "graph"}"#,
];

#[test]
fn an_entry_the_import_refuses_is_refused_beside_valid_ones() {
    for bad in MALFORMED {
        for body in [
            format!(
                r#"{{"collections": {{"good": {{"type": "document", "documents": {{"k": {{}}}}}}, "zbad": {bad}}}}}"#
            ),
            format!(
                r#"{{"collections": {{"zbad": {bad}, "good": {{"type": "edge", "indexes": [], "documents": {{}}}}}}}}"#
            ),
        ] {
            let error = copy_checked_snapshot(body.as_bytes(), &mut Vec::new()).unwrap_err();
            assert!(error.contains("zbad"), "{body}: {error}");
            assert!(
                error.contains("not a snapshot the import accepts"),
                "{body}: {error}"
            );
        }
    }
}

#[test]
fn entries_that_leave_settings_out_are_copied() {
    for body in [
        r#"{"collections":{}}"#,
        r#"{"collections":{"plain":{"documents":{"a":{}}}}}"#,
        r#"{"collections":{"bare":{}}}"#,
        r#"{"collections":{"typed":{"type":"edge","indexes":[],"documents":{}},"notes":{"indexes":[{"fields":["n"],"unique":true}]}}}"#,
    ] {
        let mut out = Vec::new();
        copy_checked_snapshot(body.as_bytes(), &mut out).unwrap_or_else(|e| panic!("{body}: {e}"));
        assert_eq!(out, body.as_bytes());
    }
}

#[test]
fn a_large_snapshot_is_checked_entry_by_entry() {
    let documents: Vec<String> = (0..5_000)
        .map(|i| format!(r#""k{i}":{{"text":"{}"}}"#, "x".repeat(100)))
        .collect();
    let collections: Vec<String> = (0..20)
        .map(|c| {
            format!(
                r#""c{c}":{{"type":"document","documents":{{{}}}}}"#,
                documents.join(",")
            )
        })
        .collect();
    let body = format!(r#"{{"collections":{{{}}}}}"#, collections.join(","));
    let mut out = Vec::new();
    copy_checked_snapshot(body.as_bytes(), &mut out).unwrap();
    assert_eq!(out.len(), body.len());
}
