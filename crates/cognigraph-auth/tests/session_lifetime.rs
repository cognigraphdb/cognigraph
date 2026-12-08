//! A session token's expiry is its issue time plus the configured lifetime.
//! At the largest accepted lifetime it lies in the future and verifies; a
//! lifetime too large to add saturates instead of wrapping to an instant in
//! the past, so the session never arrives already expired.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cognigraph_auth::jwt::{issue, verify};
use cognigraph_auth::{MAX_TOKEN_TTL_SECS, Role, User};

const SECRET: &str = "synthetic-session-secret-of-at-least-32-bytes";

fn user() -> User {
    User {
        key: "u1".into(),
        username: "holder".into(),
        role: Role::Viewer,
        tenant: "default".into(),
    }
}

fn expiry(token: &str) -> u64 {
    let payload = token.split('.').nth(1).unwrap();
    let claims: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap();
    claims["exp"].as_u64().unwrap()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn the_largest_accepted_lifetime_verifies() {
    let before = now();
    let token = issue(&user(), 1, SECRET, MAX_TOKEN_TTL_SECS);
    let exp = expiry(&token);
    assert!(exp >= before + MAX_TOKEN_TTL_SECS, "{exp}");
    assert!(exp <= now() + MAX_TOKEN_TTL_SECS, "{exp}");
    assert_eq!(verify(&token, SECRET).unwrap().user.key, "u1");
}

#[test]
fn a_lifetime_too_large_to_add_saturates_instead_of_wrapping() {
    for ttl in [u64::MAX, u64::MAX - 1, MAX_TOKEN_TTL_SECS + 1] {
        let token = issue(&user(), 1, SECRET, ttl);
        let exp = expiry(&token);
        assert!(exp > now(), "ttl {ttl}: exp {exp} is in the past");
        assert_eq!(verify(&token, SECRET).unwrap().user.key, "u1", "ttl {ttl}");
    }
    assert_eq!(expiry(&issue(&user(), 1, SECRET, u64::MAX)), u64::MAX);
}
