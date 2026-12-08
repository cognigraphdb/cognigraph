//! User administration over HTTP: a password set through the API has at
//! least `MIN_PASSWORD_CHARS` characters, a username is not blank, the last
//! Admin of a tenant cannot be deleted, and a token lifetime past the
//! maximum is refused, all with 4xx and nothing changed.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_auth::{AuthProvider, MIN_PASSWORD_CHARS, Role, Scope};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::auth_middleware::{ScopePolicy, check};
use crate::state::AppState;

const SECRET: &str = "synthetic-bounds-secret";

async fn state() -> AppState {
    let backend = Arc::new(NativeBackend::new());
    let auth = Arc::new(AuthProvider::new(backend.clone()).await.unwrap());
    let mut state = AppState::new_shared(backend).with_jwt(SECRET.into(), 3600);
    state.auth = Some(auth);
    state
}

fn app(state: &AppState) -> Router {
    Router::new()
        .nest("/auth", crate::routes::auth::router(state.clone()))
        .nest(
            "/users",
            super::router().route_layer(axum::middleware::from_fn_with_state(
                (
                    state.clone(),
                    ScopePolicy {
                        read: Scope::Admin,
                        write: Scope::Admin,
                    },
                ),
                check,
            )),
        )
        .nest("/tenants", crate::routes::tenants::router())
        .with_state(state.clone())
}

async fn call(
    state: &AppState,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let request = match body {
        Some(body) => request
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())),
        None => request.body(Body::empty()),
    }
    .unwrap();
    let response = app(state).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn finish(state: AppState) {
    #[cfg(feature = "enterprise")]
    state.jobs.shutdown().await;
    let _ = state;
}

fn short() -> String {
    "x".repeat(MIN_PASSWORD_CHARS - 1)
}

#[tokio::test]
async fn passwords_set_through_the_api_have_a_minimum_length() {
    let state = state().await;
    let auth = state.auth.clone().unwrap();
    let admin = auth
        .create_user("boss", "synthetic-boss-password", Role::Admin)
        .await
        .unwrap();
    let token = auth
        .create_token(&admin.key, "t", None)
        .await
        .unwrap()
        .token;

    let (status, body) = call(
        &state,
        "POST",
        "/users",
        Some(&token),
        Some(json!({"username": "new", "password": short(), "role": "viewer"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("at least"), "{body}");
    let (status, body) = call(
        &state,
        "POST",
        "/users",
        Some(&token),
        Some(json!({"username": "  ", "password": "synthetic-long-enough", "role": "viewer"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = call(
        &state,
        "POST",
        "/users",
        Some(&token),
        Some(json!({"username": "new", "password": "x".repeat(MIN_PASSWORD_CHARS), "role": "viewer"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let new_key = body["key"].as_str().unwrap().to_string();

    let (status, body) = call(
        &state,
        "POST",
        &format!("/users/{new_key}/password"),
        Some(&token),
        Some(json!({"password": short()})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = call(
        &state,
        "POST",
        "/auth/password",
        Some(&token),
        Some(json!({"current_password": "synthetic-boss-password", "new_password": short()})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    auth.verify_password("boss", "synthetic-boss-password")
        .await
        .unwrap();

    // Multi-byte characters count as characters, not bytes.
    let (status, body) = call(
        &state,
        "POST",
        "/users",
        Some(&token),
        Some(json!({"username": "wide", "password": "é".repeat(MIN_PASSWORD_CHARS - 1), "role": "viewer"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    finish(state).await;
}

#[cfg(feature = "enterprise")]
#[tokio::test]
async fn the_tenant_admin_bootstrap_needs_the_minimum_too() {
    let state = state().await;
    let (status, body) = call(
        &state,
        "POST",
        "/tenants/default/admin",
        None,
        Some(json!({"username": "first", "password": short()})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        state
            .auth
            .as_ref()
            .unwrap()
            .list_users()
            .await
            .unwrap()
            .is_empty()
    );
    finish(state).await;
}

#[tokio::test]
async fn the_last_admin_stays_and_token_lifetimes_are_bounded() {
    let state = state().await;
    let auth = state.auth.clone().unwrap();
    let first = auth
        .create_user("first", "synthetic-first-password", Role::Admin)
        .await
        .unwrap();
    let second = auth
        .create_user("second", "synthetic-second-password", Role::Admin)
        .await
        .unwrap();
    let token = auth
        .create_token(&first.key, "t", None)
        .await
        .unwrap()
        .token;

    let (status, body) = call(
        &state,
        "DELETE",
        &format!("/users/{}", second.key),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        &state,
        "DELETE",
        &format!("/users/{}", first.key),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(auth.get_user(&first.key).await.unwrap().is_some());

    let (status, body) = call(
        &state,
        "POST",
        &format!("/users/{}/tokens", first.key),
        Some(&token),
        Some(json!({"name": "forever-and-more", "expires_in_secs": u64::MAX})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let rotated = auth.create_token(&first.key, "r", None).await.unwrap();
    for ttl in [cognigraph_auth::MAX_TOKEN_TTL_SECS + 1, u64::MAX] {
        let (status, body) = call(
            &state,
            "POST",
            &format!("/users/{}/tokens/{}/rotate", first.key, rotated.key),
            Some(&token),
            Some(json!({ "expires_in_secs": ttl })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{ttl}: {body}");
    }
    auth.validate_token(&rotated.token).await.unwrap();
    finish(state).await;
}
