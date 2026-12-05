//! Password changes, Admin resets and session revocation over HTTP: a
//! session issued before the change is refused, one issued after it is
//! admitted, and API tokens keep working.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_auth::{AuthProvider, Role, Scope};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::auth_middleware::{ScopePolicy, check};
use crate::state::AppState;

const SECRET: &str = "password-route-secret";

async fn state() -> AppState {
    let backend = Arc::new(NativeBackend::new());
    let auth = Arc::new(AuthProvider::new(backend.clone()).await.unwrap());
    let mut state = AppState::new_shared(backend).with_jwt(SECRET.into(), 3600);
    state.auth = Some(auth);
    state
}

fn app(state: &AppState) -> Router {
    Router::new()
        .nest("/auth", super::router(state.clone()))
        .nest(
            "/users",
            crate::routes::users::router().route_layer(axum::middleware::from_fn_with_state(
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

async fn login(state: &AppState, username: &str, password: &str) -> Option<String> {
    let (status, body) = call(
        state,
        "POST",
        "/auth/login",
        None,
        Some(json!({"username": username, "password": password})),
    )
    .await;
    (status == StatusCode::OK).then(|| body["token"].as_str().unwrap().to_string())
}

async fn admitted(state: &AppState, token: &str) -> StatusCode {
    call(state, "GET", "/auth/session", Some(token), None)
        .await
        .0
}

async fn finish(state: AppState) {
    #[cfg(feature = "enterprise")]
    state.jobs.shutdown().await;
    let _ = state;
}

#[tokio::test]
async fn changing_the_own_password_ends_earlier_sessions_only() {
    let state = state().await;
    let auth = state.auth.clone().unwrap();
    let vera = auth
        .create_user("vera", "first-password", Role::Viewer)
        .await
        .unwrap();
    let grant = auth.create_token(&vera.key, "ci", None).await.unwrap();
    let before = login(&state, "vera", "first-password").await.unwrap();
    assert_eq!(admitted(&state, &before).await, StatusCode::OK);

    let (status, body) = call(
        &state,
        "POST",
        "/auth/password",
        Some(&before),
        Some(json!({"current_password": "wrong", "new_password": "second-password"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(admitted(&state, &before).await, StatusCode::OK);

    let (status, body) = call(
        &state,
        "POST",
        "/auth/password",
        Some(&before),
        Some(json!({"current_password": "first-password", "new_password": "second-password"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(admitted(&state, &before).await, StatusCode::UNAUTHORIZED);
    assert!(login(&state, "vera", "first-password").await.is_none());
    let after = login(&state, "vera", "second-password").await.unwrap();
    assert_eq!(admitted(&state, &after).await, StatusCode::OK);
    assert_eq!(admitted(&state, &grant.token).await, StatusCode::OK);

    // An API token holder can change the password with the current one.
    let (status, _) = call(
        &state,
        "POST",
        "/auth/password",
        Some(&grant.token),
        Some(json!({"current_password": "second-password", "new_password": "third-password"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admitted(&state, &after).await, StatusCode::UNAUTHORIZED);
    assert_eq!(admitted(&state, &grant.token).await, StatusCode::OK);
    finish(state).await;
}

#[tokio::test]
async fn revoking_the_own_sessions_keeps_the_password() {
    let state = state().await;
    let auth = state.auth.clone().unwrap();
    auth.create_user("vera", "pw-vera", Role::Viewer)
        .await
        .unwrap();
    let first = login(&state, "vera", "pw-vera").await.unwrap();
    let second = login(&state, "vera", "pw-vera").await.unwrap();
    let (status, _) = call(&state, "DELETE", "/auth/sessions", Some(&first), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admitted(&state, &first).await, StatusCode::UNAUTHORIZED);
    assert_eq!(admitted(&state, &second).await, StatusCode::UNAUTHORIZED);
    let later = login(&state, "vera", "pw-vera").await.unwrap();
    assert_eq!(admitted(&state, &later).await, StatusCode::OK);
    // Without a verified identity there is nothing to change or revoke.
    assert_eq!(
        call(&state, "DELETE", "/auth/sessions", None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &state,
            "POST",
            "/auth/password",
            None,
            Some(json!({"current_password": "pw-vera", "new_password": "x-new"})),
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    finish(state).await;
}

#[tokio::test]
async fn an_admin_resets_a_password_and_revokes_sessions_in_the_tenant() {
    let state = state().await;
    let auth = state.auth.clone().unwrap();
    auth.create_user("ada", "pw-ada", Role::Admin)
        .await
        .unwrap();
    let vera = auth
        .create_user("vera", "pw-vera", Role::Viewer)
        .await
        .unwrap();
    let host = auth
        .create_user("root", "pw-root", Role::HostAdmin)
        .await
        .unwrap();
    let grant = auth.create_token(&vera.key, "ci", None).await.unwrap();
    let admin = login(&state, "ada", "pw-ada").await.unwrap();
    let before = login(&state, "vera", "pw-vera").await.unwrap();

    // Not an Admin: refused, nothing changes.
    let (status, _) = call(
        &state,
        "POST",
        &format!("/users/{}/password", vera.key),
        Some(&before),
        Some(json!({"password": "taken-over"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(admitted(&state, &before).await, StatusCode::OK);

    let (status, body) = call(
        &state,
        "POST",
        &format!("/users/{}/password", vera.key),
        Some(&admin),
        Some(json!({"password": "reset-by-admin"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(admitted(&state, &before).await, StatusCode::UNAUTHORIZED);
    assert_eq!(admitted(&state, &admin).await, StatusCode::OK);
    assert_eq!(admitted(&state, &grant.token).await, StatusCode::OK);
    let after = login(&state, "vera", "reset-by-admin").await.unwrap();
    assert_eq!(admitted(&state, &after).await, StatusCode::OK);

    let (status, _) = call(
        &state,
        "DELETE",
        &format!("/users/{}/sessions", vera.key),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admitted(&state, &after).await, StatusCode::UNAUTHORIZED);
    assert!(login(&state, "vera", "reset-by-admin").await.is_some());

    // The host control plane and unknown keys are not tenant users.
    for key in [host.key.as_str(), "missing"] {
        for (method, path, body) in [
            (
                "POST",
                format!("/users/{key}/password"),
                Some(json!({"password": "x-new"})),
            ),
            ("DELETE", format!("/users/{key}/sessions"), None),
        ] {
            let (status, _) = call(&state, method, &path, Some(&admin), body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        }
    }
    assert!(login(&state, "root", "pw-root").await.is_some());

    // An empty password is refused.
    let (status, _) = call(
        &state,
        "POST",
        &format!("/users/{}/password", vera.key),
        Some(&admin),
        Some(json!({"password": " "})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    finish(state).await;
}

#[tokio::test]
async fn a_password_owned_by_a_variable_is_refused_with_its_name() {
    let state = state().await;
    let auth = state.auth.clone().unwrap();
    auth.bootstrap_admin("from-variable", "COGNIGRAPH_ADMIN_PASSWORD")
        .await
        .unwrap();
    let admin = login(&state, "admin", "from-variable").await.unwrap();
    let key = auth
        .verify_password("admin", "from-variable")
        .await
        .unwrap()
        .key;
    for (path, body) in [
        (
            "/auth/password".to_string(),
            json!({"current_password": "from-variable", "new_password": "from-api"}),
        ),
        (
            format!("/users/{key}/password"),
            json!({"password": "from-api"}),
        ),
    ] {
        let (status, body) = call(&state, "POST", &path, Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert!(
            body.to_string().contains("COGNIGRAPH_ADMIN_PASSWORD"),
            "{body}"
        );
    }
    assert_eq!(admitted(&state, &admin).await, StatusCode::OK);
    finish(state).await;
}
