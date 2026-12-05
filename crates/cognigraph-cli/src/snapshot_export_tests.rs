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
