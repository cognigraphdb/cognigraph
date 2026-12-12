//! Over HTTP, on an in-memory store: a document key or a collection name
//! with a NUL character is refused with 400 and leaves nothing behind, as a
//! persistent store refuses it, so an export of the in-memory store imports
//! into a persistent one.

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use cognigraph_auth::{Role, User};
use cognigraph_native::NativeBackend;
use serde_json::json;
use tower::ServiceExt;

use crate::state::AppState;

fn admin() -> User {
    User {
        username: "admin".into(),
        role: Role::Admin,
        tenant: "default".into(),
        key: "admin".into(),
    }
}

async fn send(state: &AppState, path: &str, body: serde_json::Value) -> (StatusCode, String) {
    let app = Router::new()
        .nest("/api/documents", super::documents::router())
        .nest("/api/collections", super::collections::router())
        .nest("/api/batch", super::batch::router())
        .with_state(state.clone())
        .layer(Extension(admin()));
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn a_nul_in_a_key_or_collection_name_is_refused_on_an_in_memory_store() {
    let state = AppState::new(NativeBackend::new());
    for (path, body) in [
        (
            "/api/documents",
            json!({"collection": "notes", "_key": "a\u{0}b"}),
        ),
        (
            "/api/documents",
            json!({"collection": "no\u{0}tes", "_key": "a"}),
        ),
        ("/api/collections", json!({"name": "no\u{0}tes"})),
        (
            "/api/batch",
            json!({"ops": [{"op": "insert", "collection": "notes", "doc": {"_key": "a\u{0}b"}}]}),
        ),
    ] {
        let (status, answer) = send(&state, path, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}: {answer}");
    }
    assert!(state.backend.list_collections().await.unwrap().is_empty());
}
