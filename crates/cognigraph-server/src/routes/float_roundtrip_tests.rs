//! Doubles in request bodies keep their exact value: a document written and
//! read back over HTTP, and a snapshot exported and imported over HTTP, print
//! the same digits they were sent with.

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use cognigraph_auth::{Role, User};
use cognigraph_native::NativeBackend;
use serde_json::Value;
use tower::ServiceExt;

use crate::state::AppState;

const DOUBLES: &str = include_str!("../../../../fixtures/doubles.json");

fn admin() -> User {
    User {
        username: "admin".into(),
        role: Role::Admin,
        tenant: "default".into(),
        key: "admin".into(),
    }
}

fn app(state: &AppState) -> Router {
    Router::new()
        .nest("/api/documents", super::documents::router())
        .nest("/api/admin", super::admin::router())
        .with_state(state.clone())
        .layer(Extension(admin()))
}

async fn send(state: &AppState, method: &str, path: &str, body: String) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    let response = app(state).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn stored_values(state: &AppState) -> String {
    let (status, body) = send(state, "GET", "/api/documents/m/f", String::new()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let doc: Value = serde_json::from_str(&body).unwrap();
    serde_json::to_string(&doc["values"]).unwrap()
}

#[tokio::test]
async fn doubles_keep_their_digits_through_the_http_api_and_a_snapshot() {
    let state = AppState::new(NativeBackend::new());
    let body = format!(
        r#"{{"collection":"m","_key":"f","values":{}}}"#,
        DOUBLES.trim()
    );
    let (status, answer) = send(&state, "POST", "/api/documents", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(stored_values(&state).await, DOUBLES.trim());

    let (status, snapshot) = send(&state, "GET", "/api/admin/export", String::new()).await;
    assert_eq!(status, StatusCode::OK, "{snapshot}");
    let restored = AppState::new(NativeBackend::new());
    let (status, answer) = send(&restored, "POST", "/api/admin/import", snapshot).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(stored_values(&restored).await, DOUBLES.trim());
    #[cfg(feature = "enterprise")]
    {
        state.jobs.shutdown().await;
        restored.jobs.shutdown().await;
    }
}
