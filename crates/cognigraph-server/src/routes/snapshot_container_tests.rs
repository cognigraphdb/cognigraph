//! `POST /api/admin/import` refuses a snapshot whose collection entry
//! supplies `documents`, `indexes` or `type` in a shape no export writes,
//! and writes nothing of it, not even the valid collections beside it.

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

async fn import(state: &AppState, body: serde_json::Value) -> (StatusCode, String) {
    let app = Router::new()
        .nest("/api/admin", super::admin::router())
        .with_state(state.clone())
        .layer(Extension(admin()));
    let request = Request::builder()
        .method("POST")
        .uri("/api/admin/import")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn a_malformed_collection_entry_refuses_the_import_and_writes_nothing() {
    for (what, bad) in [
        (
            "documents as an array",
            json!({"type": "document", "documents": [{"_key": "a"}]}),
        ),
        (
            "indexes as an object",
            json!({"type": "document", "indexes": {}, "documents": {}}),
        ),
        (
            "an unknown type",
            json!({"type": "graph", "documents": {"a": {}}}),
        ),
        ("an entry that is a number", json!(7)),
    ] {
        let state = AppState::new(NativeBackend::new());
        let (status, body) = import(
            &state,
            json!({"collections": {
                "good": {"type": "document", "documents": {"g": {"v": 1}}},
                "bad": bad,
            }}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {body}");
        assert!(
            body.contains("bad"),
            "{what}: the refusal names the entry: {body}"
        );
        let collections = state.backend.list_collections().await.unwrap();
        assert!(
            collections
                .iter()
                .all(|info| info.name != "good" && info.name != "bad"),
            "{what}: the refused import wrote {collections:?}"
        );
    }
}
