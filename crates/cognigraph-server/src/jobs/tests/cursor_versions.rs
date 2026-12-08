//! Job cursors carry one version: a v1 cursor from before cursor positions
//! were base64url encoded is refused like any stale cursor.

use super::*;

const FINGERPRINT: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn a_v1_cursor_is_refused_like_any_stale_cursor() {
    let v1 = format!("v1.list.{}.default~job-1", &FINGERPRINT[..16]);
    let error = decode_cursor(&v1, "list", FINGERPRINT).expect_err("v1 is retired");
    assert!(
        error.to_string().contains("invalid or stale list cursor"),
        "{error}"
    );
}

#[test]
fn the_same_position_as_a_v2_cursor_still_decodes() {
    let v2 = encode_scoped_cursor("list", FINGERPRINT, "default~job-1");
    assert_eq!(
        decode_cursor(&v2, "list", FINGERPRINT).unwrap(),
        "default~job-1"
    );
}
