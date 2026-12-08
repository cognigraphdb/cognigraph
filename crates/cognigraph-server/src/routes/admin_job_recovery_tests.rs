//! `POST /api/admin/jobs/recover` in single-tenant mode.

use super::*;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use cognigraph_native::NativeBackend;
use std::sync::Arc;
use tower::ServiceExt;

async fn call(body: &str) -> (StatusCode, serde_json::Value) {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let app = router().with_state(state);
    let response = app
        .oneshot(
            Request::post("/jobs/recover")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn recovery_reports_nothing_on_a_healthy_default_tenant() {
    let (status, body) = call("{}").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["dry_run"], false);
    assert_eq!(body["count"], 0);
    assert_eq!(body["jobs"], serde_json::json!([]));

    let (status, body) = call(r#"{"dry_run": true}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["dry_run"], true);
}

#[tokio::test]
async fn recovery_refuses_unknown_options() {
    let (status, _) = call(r#"{"dryrun": true}"#).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}
