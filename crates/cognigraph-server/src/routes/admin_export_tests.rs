//! The export route streams the backend's chunked snapshot: the body is the
//! snapshot, it is sent without a precomputed length (so it is never built
//! whole in the response), and only an Admin may read it.

use axum::body::{Body, HttpBody, to_bytes};
use axum::http::{Request, StatusCode, header};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

fn user(role: Role) -> User {
    User {
        username: "someone".into(),
        role,
        tenant: "default".into(),
        key: "someone".into(),
    }
}

async fn export(state: &AppState, role: Option<Role>) -> axum::response::Response {
    let app = router().with_state(state.clone());
    let app = match role {
        Some(role) => app.layer(Extension(user(role))),
        None => app,
    };
    app.oneshot(Request::get("/export").body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn the_export_is_streamed_and_is_the_backends_snapshot() {
    let backend = NativeBackend::new();
    for i in 0..3_000 {
        backend
            .create_document(
                "notes",
                json!({"_key": format!("n{i}"), "text": "z".repeat(100)}),
            )
            .await
            .unwrap();
    }
    let state = AppState::new(backend);
    let response = export(&state, Some(Role::Admin)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        response.body().size_hint().exact(),
        None,
        "streamed, not buffered"
    );
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body, state.backend.export_snapshot().await.unwrap());
    assert_eq!(
        body["collections"]["notes"]["documents"]
            .as_object()
            .unwrap()
            .len(),
        3_000
    );
    #[cfg(feature = "enterprise")]
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn only_an_admin_may_export() {
    let state = AppState::new(NativeBackend::new());
    for role in [None, Some(Role::Viewer), Some(Role::Editor)] {
        assert_eq!(
            export(&state, role).await.status(),
            StatusCode::FORBIDDEN,
            "{role:?}"
        );
    }
    #[cfg(feature = "enterprise")]
    state.jobs.shutdown().await;
}
