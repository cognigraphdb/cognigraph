//! What a sign-in and a token check cost: neither scans its collection, an
//! unknown username costs a password verification like a known one, and
//! hashing runs off the async worker that serves requests.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cognigraph_auth::{AuthProvider, Role, TOKENS_COLLECTION, USERS_COLLECTION};
use support::listing_counter::ListingCounter;

const PASSWORD: &str = "synthetic-login-cost";

async fn provider(users: usize, tokens: usize) -> (Arc<ListingCounter>, AuthProvider, String) {
    let backend = Arc::new(ListingCounter::new());
    let auth = AuthProvider::new(backend.clone()).await.unwrap();
    let mut first = None;
    for n in 0..users {
        let user = auth
            .create_user(&format!("user{n}"), PASSWORD, Role::Viewer)
            .await
            .unwrap();
        first.get_or_insert(user.key);
    }
    let mut token = String::new();
    for n in 0..tokens {
        token = auth
            .create_token(first.as_ref().unwrap(), &format!("t{n}"), None)
            .await
            .unwrap()
            .token;
    }
    backend.take(USERS_COLLECTION);
    backend.take(TOKENS_COLLECTION);
    (backend, auth, token)
}

#[tokio::test]
async fn a_token_check_reads_one_record_not_the_collection() {
    let (backend, auth, token) = provider(1, 30).await;
    assert_eq!(auth.validate_token(&token).await.unwrap().username, "user0");
    assert!(auth.validate_token("cg_not-a-token").await.is_err());
    assert!(auth.validate_token(&format!("{token}x")).await.is_err());
    assert_eq!(
        backend.take(TOKENS_COLLECTION),
        0,
        "the token check listed _tokens"
    );
}

#[tokio::test]
async fn a_sign_in_reads_the_named_accounts_not_the_collection() {
    let (backend, auth, _) = provider(5, 0).await;
    assert_eq!(
        auth.sign_in("user3", PASSWORD).await.unwrap().0.username,
        "user3"
    );
    assert!(auth.sign_in("user3", "wrong").await.is_err());
    assert!(auth.sign_in("nobody", PASSWORD).await.is_err());
    assert_eq!(
        backend.take(USERS_COLLECTION),
        0,
        "the sign-in listed _users"
    );
}

/// The fastest of three runs, to keep scheduling noise out of a comparison.
async fn fastest(auth: &AuthProvider, username: &str) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..3 {
        let started = Instant::now();
        assert!(auth.sign_in(username, "wrong-password").await.is_err());
        best = best.min(started.elapsed());
    }
    best
}

#[tokio::test]
async fn an_unknown_username_costs_a_verification_like_a_known_one() {
    let (_, auth, _) = provider(1, 0).await;
    let known = fastest(&auth, "user0").await;
    let unknown = fastest(&auth, "nobody").await;
    assert!(
        unknown * 2 > known,
        "an unknown name answered in {unknown:?}, a known one in {known:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn hashing_leaves_the_async_worker_free() {
    let (_, auth, _) = provider(1, 0).await;
    let ticks = Arc::new(AtomicUsize::new(0));
    let ticker = {
        let ticks = ticks.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(1)).await;
                ticks.fetch_add(1, Ordering::Relaxed);
            }
        })
    };
    tokio::task::yield_now().await;
    let before = ticks.load(Ordering::Relaxed);
    let started = Instant::now();
    auth.sign_in("user0", PASSWORD).await.unwrap();
    auth.create_user("another", PASSWORD, Role::Viewer)
        .await
        .unwrap();
    let elapsed = started.elapsed();
    let during = ticks.load(Ordering::Relaxed) - before;
    ticker.abort();
    // One tick per 5 ms of hashing, but never more than twenty: `elapsed`
    // also counts time the machine gave to no thread at all. A blocked worker
    // ticks a few times at most, however long the hashing takes.
    let expected = (elapsed.as_millis() / 5).clamp(2, 20) as usize;
    assert!(
        during >= expected,
        "{during} ticks during {elapsed:?} of hashing"
    );
}
