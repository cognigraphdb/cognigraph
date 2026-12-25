//! Failed sign-ins are throttled per account and source address: the next
//! attempt is refused with 429 and a Retry-After, without checking the
//! password, while other sources and other accounts still sign in.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use cognigraph_auth::{AuthProvider, Role};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::login_throttle::{PER_ACCOUNT_AND_SOURCE, WINDOW_SECS};
use crate::state::AppState;

const PASSWORD: &str = "synthetic-throttle-password";

async fn state() -> AppState {
    let backend = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(backend.clone()).await.unwrap();
    auth.create_user("alice", PASSWORD, Role::Viewer)
        .await
        .unwrap();
    auth.create_user("bob", PASSWORD, Role::Viewer)
        .await
        .unwrap();
    let mut state = AppState::new_shared(backend);
    state.auth = Some(Arc::new(auth));
    state.with_jwt("synthetic-throttle-secret".into(), 3600)
}

async fn sign_in(
    state: &AppState,
    from: &str,
    username: &str,
    password: &str,
) -> (StatusCode, Option<u64>, Value) {
    let mut request = Request::post("/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "username": username, "password": password }).to_string(),
        ))
        .unwrap();
    let peer: SocketAddr = format!("{from}:40000").parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    let response = super::router(state.clone())
        .with_state(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let retry = response
        .headers()
        .get(header::RETRY_AFTER)
        .map(|value| value.to_str().unwrap().parse().unwrap());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        retry,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn repeated_failures_refuse_that_account_from_that_source() {
    let state = state().await;
    for _ in 0..PER_ACCOUNT_AND_SOURCE {
        let (status, _, _) = sign_in(&state, "192.0.2.1", "alice", "wrong").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    // Refused even with the right password, and told when to come back.
    let (status, retry, body) = sign_in(&state, "192.0.2.1", "alice", PASSWORD).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    let retry = retry.expect("a Retry-After header");
    assert!(retry > 0 && retry <= WINDOW_SECS, "{retry}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("too many failed sign-ins"),
        "{body}"
    );
    assert_eq!(body["code"], "rate_limited");
    // Another source, and another account from this source, still sign in.
    assert_eq!(
        sign_in(&state, "192.0.2.2", "alice", PASSWORD).await.0,
        StatusCode::OK
    );
    assert_eq!(
        sign_in(&state, "192.0.2.1", "bob", PASSWORD).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_success_before_the_limit_starts_the_count_again() {
    let state = state().await;
    for _ in 0..PER_ACCOUNT_AND_SOURCE - 1 {
        sign_in(&state, "192.0.2.1", "alice", "wrong").await;
    }
    assert_eq!(
        sign_in(&state, "192.0.2.1", "alice", PASSWORD).await.0,
        StatusCode::OK
    );
    for _ in 0..PER_ACCOUNT_AND_SOURCE - 1 {
        assert_eq!(
            sign_in(&state, "192.0.2.1", "alice", "wrong").await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        sign_in(&state, "192.0.2.1", "alice", PASSWORD).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn an_unknown_name_counts_like_a_known_one() {
    let state = state().await;
    for _ in 0..PER_ACCOUNT_AND_SOURCE {
        sign_in(&state, "192.0.2.1", "nobody", "wrong").await;
    }
    assert_eq!(
        sign_in(&state, "192.0.2.1", "nobody", "wrong").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn a_password_that_opens_accounts_in_several_tenants_is_not_a_failure() {
    let state = state().await;
    let auth = state.auth.as_deref().unwrap();
    for tenant in ["acme", "globex"] {
        auth.create_tenant(tenant, None).await.unwrap();
        auth.create_user_in("carol", PASSWORD, Role::Viewer, tenant)
            .await
            .unwrap();
    }
    // The password is right; only the tenant is missing. Asking again past
    // the limit is answered the same way, never refused.
    for _ in 0..=PER_ACCOUNT_AND_SOURCE {
        let (status, _, body) = sign_in(&state, "192.0.2.1", "carol", PASSWORD).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        assert_eq!(body["code"], "tenant_required", "{body}");
    }
}
