//! A refused or failed snapshot import lifts the job pause it set, unless
//! the importing tenant's own promotion authority is degraded. Then the
//! tenant keeps a fence of its own that queue status explains, and a
//! successful promotion recovery lifts it. Another tenant's health plays no
//! part.

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

use super::*;
use crate::jobs::{JobActor, JobKind};

fn admin_user() -> User {
    User {
        username: "admin".into(),
        role: Role::Admin,
        tenant: "default".into(),
        key: "admin".into(),
    }
}

async fn seeded() -> AppState {
    let store = Arc::new(NativeBackend::new());
    store
        .create_document(
            "space_types",
            json!({
                "_key": "pharma",
                "id": "pharma",
                "entities": [{"name": "Meridian", "type": "org"}],
                "relation_rules": []
            }),
        )
        .await
        .unwrap();
    let state = AppState::new_shared(store);
    state.jobs.pause_worker_claims();
    state
}

/// A snapshot the import refuses before writing anything: a document that
/// states another identity than its place in the snapshot.
async fn refused_import(state: &AppState) -> StatusCode {
    let app = router()
        .with_state(state.clone())
        .layer(Extension(admin_user()));
    let snapshot = json!({"collections": {
        "notes": {"type": "document", "documents": {"x": {"_id": "notes/y"}}}
    }});
    let request = Request::post("/import")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&snapshot).unwrap()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let _ = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    status
}

async fn submit(state: &AppState, key: &str) -> Result<(), CogniGraphError> {
    state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            key,
            JobKind::ConstructEvaluate,
            json!({
                "space_type": "pharma",
                "eval": {"space_id": "pharma", "expected": [], "forbidden": []}
            }),
        )
        .await
        .map(|_| ())
}

async fn status(state: &AppState) -> Value {
    state
        .jobs
        .operator_status(state, "default", "default")
        .await
        .unwrap()
}

/// The promotion recover route needs a signed-in Admin; it is called
/// directly with one on a copy of the state that shares its managers.
async fn recover_promotions(state: &AppState) -> Result<Value, AppError> {
    let mut signed_in = state.clone();
    let auth = Arc::new(
        cognigraph_auth::AuthProvider::new(Arc::new(NativeBackend::new()))
            .await
            .unwrap(),
    );
    signed_in.auth = Some(auth.clone());
    let admin = auth
        .create_user("import-admin", "import-password", Role::Admin)
        .await
        .unwrap();
    crate::routes::promotions::recover(State(signed_in), Some(Extension(admin)))
        .await
        .map(|json| json.0)
}

#[tokio::test]
async fn a_refused_import_resumes_jobs_while_another_tenant_is_degraded() {
    let state = seeded().await;
    state
        .promotions
        .record_error("other", "another tenant's authority is degraded".into());
    assert!(state.promotions.health().is_err());

    assert_eq!(refused_import(&state).await, StatusCode::BAD_REQUEST);

    let body = status(&state).await;
    assert_eq!(body["paused"], false, "{body}");
    assert_eq!(body["pause_reason"], Value::Null, "{body}");
    submit(&state, "after-refused-import").await.unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_failed_import_on_a_degraded_tenant_stays_fenced_until_promotion_recovery() {
    let state = seeded().await;
    state
        .promotions
        .record_error("default", "a head projection could not be written".into());

    assert_ne!(refused_import(&state).await, StatusCode::OK);

    let error = submit(&state, "while-fenced").await.unwrap_err();
    assert!(matches!(error, CogniGraphError::Forbidden(_)), "{error:?}");
    let body = status(&state).await;
    assert_eq!(body["paused"], true, "{body}");
    let reason = body["pause_reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("snapshot import failed")
            && reason.contains("a head projection could not be written")
            && reason.contains("/api/admin/promotions/recover"),
        "{body}"
    );

    let recovered = recover_promotions(&state).await.unwrap();
    assert_eq!(recovered["healthy"], true, "{recovered}");

    let body = status(&state).await;
    assert_eq!(body["paused"], false, "{body}");
    assert_eq!(body["pause_reason"], Value::Null, "{body}");
    submit(&state, "after-recovery").await.unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn promotion_recovery_does_not_lift_a_suspension() {
    let state = seeded().await;
    state
        .promotions
        .record_error("default", "a head projection could not be written".into());
    assert_ne!(refused_import(&state).await, StatusCode::OK);
    state.jobs.pause_tenant("default").await;

    recover_promotions(&state).await.unwrap();

    let body = status(&state).await;
    assert_eq!(body["paused"], true, "{body}");
    let reason = body["pause_reason"].as_str().unwrap_or_default();
    assert!(
        !reason.contains("snapshot import failed") && reason.contains("suspended"),
        "{body}"
    );
    let error = submit(&state, "while-suspended").await.unwrap_err();
    assert!(matches!(error, CogniGraphError::Forbidden(_)), "{error:?}");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn activation_lifts_an_import_fence() {
    let state = seeded().await;
    state
        .promotions
        .record_error("default", "a head projection could not be written".into());
    assert_ne!(refused_import(&state).await, StatusCode::OK);
    assert!(state.jobs.tenant_paused("default"));

    // A suspend and activate cycle recovers the queue with `resume`.
    state.jobs.pause_tenant("default").await;
    state
        .jobs
        .resume_and_recover(state.clone(), "default".into(), "default".into())
        .await
        .unwrap();

    let body = status(&state).await;
    assert_eq!(body["paused"], false, "{body}");
    assert_eq!(body["pause_reason"], Value::Null, "{body}");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_new_incarnation_does_not_inherit_an_import_fence() {
    let state = seeded().await;
    state
        .promotions
        .record_error("default", "a head projection could not be written".into());
    assert_ne!(refused_import(&state).await, StatusCode::OK);

    // Retirement pauses first; the next incarnation is resumed explicitly.
    state.jobs.pause_tenant("default").await;
    state.jobs.retire_tenant("default");
    state.jobs.resume_tenant("default");

    assert!(!state.jobs.tenant_paused("default"));
    assert_eq!(state.jobs.pause_reason("default"), None);
    state.jobs.shutdown().await;
}
