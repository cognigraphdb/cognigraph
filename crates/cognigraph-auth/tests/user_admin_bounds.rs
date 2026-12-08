//! User administration bounds: a username is never blank and holds no
//! control character, a tenant always keeps one Admin, and a token lifetime
//! is at most `MAX_TOKEN_TTL_SECS` (0 still means non-expiring), so the
//! expiry never overflows.

use std::sync::Arc;
use std::time::Duration;

use cognigraph_auth::{AuthProvider, MAX_TOKEN_TTL_SECS, Role, USERS_COLLECTION};
use cognigraph_core::CogniGraphError;
use cognigraph_native::NativeBackend;

mod support;
use support::listing_counter::ListingCounter;

async fn provider() -> Arc<AuthProvider> {
    let backend = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(backend).await.unwrap();
    auth.create_tenant("acme", None).await.unwrap();
    Arc::new(auth)
}

fn validation(result: Result<impl std::fmt::Debug, CogniGraphError>, needle: &str) {
    match result {
        Err(CogniGraphError::ValidationError(message)) => {
            assert!(message.contains(needle), "{message}")
        }
        other => panic!("expected a validation error about {needle}, got {other:?}"),
    }
}

#[tokio::test]
async fn blank_and_control_character_usernames_are_refused() {
    let auth = provider().await;
    for name in ["", " ", "\t", "bell\u{7}", "line\nbreak"] {
        validation(
            auth.create_user_in(name, "synthetic-password", Role::Viewer, "acme")
                .await,
            "username",
        );
        validation(
            auth.create_user(name, "synthetic-password", Role::Viewer)
                .await,
            "username",
        );
    }
    assert!(auth.list_users().await.unwrap().is_empty());
    // Unusual but printable names still work.
    for name in ["with space", "ünïcode", "a"] {
        auth.create_user_in(name, "synthetic-password", Role::Viewer, "acme")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn the_last_admin_of_a_tenant_cannot_be_deleted() {
    let auth = provider().await;
    let first = auth
        .create_user_in("first", "synthetic-password", Role::Admin, "acme")
        .await
        .unwrap();
    let second = auth
        .create_user_in("second", "synthetic-password", Role::Admin, "acme")
        .await
        .unwrap();
    let viewer = auth
        .create_user_in("viewer", "synthetic-password", Role::Viewer, "acme")
        .await
        .unwrap();
    // The default tenant's Admin does not count for acme.
    auth.create_user("admin-elsewhere", "synthetic-password", Role::Admin)
        .await
        .unwrap();

    assert!(auth.delete_user(&viewer.key).await.unwrap());
    assert!(auth.delete_user(&first.key).await.unwrap());
    match auth.delete_user(&second.key).await {
        Err(CogniGraphError::DocumentConflict(message)) => {
            assert!(message.contains("last Admin"), "{message}")
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert!(auth.get_user(&second.key).await.unwrap().is_some());
    // An unknown key is still just "not deleted".
    assert!(!auth.delete_user("no-such-user").await.unwrap());
}

/// Both deletions read the user list before either deletes, unless the
/// check and the deletion are serialised: the store holds the first listing
/// until the second arrives or 300 ms pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_admins_deleting_each_other_at_once_leave_one() {
    let backend = Arc::new(ListingCounter::new());
    let auth = Arc::new(AuthProvider::new(backend.clone()).await.unwrap());
    auth.create_tenant("acme", None).await.unwrap();
    let a = auth
        .create_user_in("a", "synthetic-password", Role::Admin, "acme")
        .await
        .unwrap();
    let b = auth
        .create_user_in("b", "synthetic-password", Role::Admin, "acme")
        .await
        .unwrap();
    backend.rendezvous(USERS_COLLECTION, 2, Duration::from_millis(300));
    let left = tokio::spawn({
        let auth = auth.clone();
        async move { auth.delete_user(&a.key).await }
    });
    let right = tokio::spawn({
        let auth = auth.clone();
        async move { auth.delete_user(&b.key).await }
    });
    let (left, right) = (left.await.unwrap(), right.await.unwrap());
    assert_eq!(
        [left.is_ok(), right.is_ok()]
            .iter()
            .filter(|ok| **ok)
            .count(),
        1,
        "{left:?} {right:?}"
    );
    let admins = auth
        .list_users()
        .await
        .unwrap()
        .into_iter()
        .filter(|user| user.role == Role::Admin)
        .count();
    assert_eq!(admins, 1);
}

#[tokio::test]
async fn token_lifetimes_are_bounded_and_never_overflow() {
    let auth = provider().await;
    let user = auth
        .create_user_in("holder", "synthetic-password", Role::Viewer, "acme")
        .await
        .unwrap();
    for ttl in [MAX_TOKEN_TTL_SECS + 1, u64::MAX] {
        validation(
            auth.create_token(&user.key, "too-long", Some(ttl)).await,
            "lifetime",
        );
    }
    let longest = auth
        .create_token(&user.key, "longest", Some(MAX_TOKEN_TTL_SECS))
        .await
        .unwrap();
    let expires = longest.expires_at.unwrap();
    assert!(expires > MAX_TOKEN_TTL_SECS, "{expires}");
    let forever = auth
        .create_token(&user.key, "forever", Some(0))
        .await
        .unwrap();
    assert_eq!(forever.expires_at, None);
    auth.validate_token(&longest.token).await.unwrap();

    for ttl in [MAX_TOKEN_TTL_SECS + 1, u64::MAX] {
        validation(auth.rotate_token(&longest.key, Some(ttl)).await, "lifetime");
    }
    // A refused rotation keeps the old secret working.
    auth.validate_token(&longest.token).await.unwrap();
    let rotated = auth
        .rotate_token(&longest.key, Some(MAX_TOKEN_TTL_SECS))
        .await
        .unwrap();
    auth.validate_token(&rotated.token).await.unwrap();
}
