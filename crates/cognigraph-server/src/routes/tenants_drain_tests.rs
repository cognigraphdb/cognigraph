//! Suspension, deletion and activation fence a tenant under the lifecycle
//! lock, which every authenticated request also takes for admission, and
//! never wait for a running job step while holding it. Suspension and
//! deletion wait outside the lock for at most the drain timeout; a deletion
//! whose step has not finished by then answers 409 and stays marked and
//! finishable, and an activation while a step is still finishing answers 409
//! before the status changes.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cognigraph_auth::{AuthProvider, DEFAULT_TENANT, TenantStatus};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::state::AppState;
use crate::tenancy::TenantRegistry;

async fn state() -> AppState {
    let backend = Arc::new(NativeBackend::new());
    let mut state = AppState::new_shared(backend.clone());
    let provider = AuthProvider::new(backend).await.unwrap();
    provider.create_tenant(DEFAULT_TENANT, None).await.unwrap();
    state.auth = Some(Arc::new(provider));
    state.tenant_registry = Some(Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    )));
    state.jobs.pause_worker_claims();
    let (status, body) = call(&state, "POST", "/", Some(json!({ "name": "acme" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    state
}

/// A lifecycle call that must finish: a handler that waits for the worker
/// under the lock would otherwise hang the test.
async fn call(
    state: &AppState,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .unwrap();
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        super::router().with_state(state.clone()).oneshot(request),
    )
    .await
    .expect("the lifecycle call returns within its bound")
    .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn admission_free(state: &AppState) -> bool {
    state.tenant_lifecycle_lock.try_lock().is_ok()
}

async fn status_of(state: &AppState, name: &str) -> Option<cognigraph_auth::Tenant> {
    state.auth.as_ref().unwrap().get_tenant(name).await.unwrap()
}

#[tokio::test]
async fn suspension_waits_for_a_running_step_without_holding_the_admission_lock() {
    let state = state().await;
    state.jobs.pretend_running(Some("acme"));
    let task = tokio::spawn({
        let state = state.clone();
        async move {
            call(
                &state,
                "POST",
                "/acme",
                Some(json!({ "status": "suspended" })),
            )
            .await
        }
    });
    for _ in 0..500 {
        if state.jobs.tenant_paused("acme") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(state.jobs.tenant_paused("acme"));
    assert!(!task.is_finished(), "suspension waits for the running step");
    assert!(
        admission_free(&state),
        "the admission lock is free while the step finishes"
    );

    state.jobs.pretend_running(None);
    let (status, body) = task.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "suspended");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn suspension_returns_after_the_drain_timeout() {
    let state = state().await;
    state
        .jobs
        .set_tenant_drain_timeout(Duration::from_millis(50));
    state.jobs.pretend_running(Some("acme"));

    let (status, body) = call(
        &state,
        "POST",
        "/acme",
        Some(json!({ "status": "suspended" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "suspended");
    assert!(state.jobs.tenant_paused("acme"));
    assert!(admission_free(&state));
    state.jobs.pretend_running(None);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_deletion_whose_step_runs_on_is_refused_and_finishable() {
    let state = state().await;
    state
        .jobs
        .set_tenant_drain_timeout(Duration::from_millis(50));
    state.jobs.pretend_running(Some("acme"));

    let (status, body) = call(&state, "DELETE", "/acme", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"].as_str().unwrap_or_default();
    assert!(
        message.contains("marked for deletion") && message.contains("retry"),
        "{body}"
    );
    assert!(admission_free(&state));
    let marked = status_of(&state, "acme").await.expect("the record stays");
    assert!(marked.deleting_since.is_some(), "{marked:?}");
    assert_eq!(marked.status, TenantStatus::Suspended);
    assert!(state.jobs.tenant_paused("acme"));

    state.jobs.pretend_running(None);
    let (status, body) = call(&state, "DELETE", "/acme", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"], true, "{body}");
    assert!(status_of(&state, "acme").await.is_none());
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn activation_is_refused_while_a_step_is_still_finishing() {
    let state = state().await;
    state
        .jobs
        .set_tenant_drain_timeout(Duration::from_millis(50));
    let (status, body) = call(
        &state,
        "POST",
        "/acme",
        Some(json!({ "status": "suspended" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // A step that outlived the suspension's wait.
    state.jobs.pretend_running(Some("acme"));

    let (status, body) = call(&state, "POST", "/acme", Some(json!({ "status": "active" }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("still finishing"),
        "{body}"
    );
    assert_eq!(
        status_of(&state, "acme").await.unwrap().status,
        TenantStatus::Suspended
    );
    assert!(admission_free(&state));

    state.jobs.pretend_running(None);
    let (status, body) = call(&state, "POST", "/acme", Some(json!({ "status": "active" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "active");
    assert!(!state.jobs.tenant_paused("acme"));
    state.jobs.shutdown().await;
}
