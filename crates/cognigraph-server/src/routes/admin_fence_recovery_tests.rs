//! The Admin recover routes run a fenced tenant's whole recovery again and
//! lift its fences once it succeeds; while the stored records are still
//! unreadable they answer with the error and the fences stay.

use super::*;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::json;
use std::sync::Arc;
use tower::ServiceExt;

use crate::jobs::JOBS_COLLECTION;
use crate::promotions::{DECISIONS_COLLECTION, scoped_key};

async fn post(state: &AppState, path: &str) -> (StatusCode, serde_json::Value) {
    let response = router()
        .with_state(state.clone())
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// The default tenant of a single store, fenced at startup by an unreadable
/// job record and an unreadable decision.
async fn fenced() -> (AppState, Arc<NativeBackend>, String) {
    let store = Arc::new(NativeBackend::new());
    let decision = scoped_key("default", "default", "d", "corrupt");
    for (collection, doc) in [
        (
            JOBS_COLLECTION,
            json!({"_key": "broken", "status": "succeeded"}),
        ),
        (
            DECISIONS_COLLECTION,
            json!({"_key": decision, "garbage": true}),
        ),
    ] {
        store
            .ensure_collection(collection, CollectionType::Document)
            .await
            .unwrap();
        store.create_document(collection, doc).await.unwrap();
    }
    let state = AppState::new_shared(store.clone());
    crate::tenancy::recover_at_startup(&state).await.unwrap();
    assert_eq!(state.tenant_recovery.failed(), ["default"]);
    (state, store, decision)
}

async fn repair(store: &NativeBackend, decision: &str) {
    store
        .delete_document(JOBS_COLLECTION, "broken")
        .await
        .unwrap();
    store
        .delete_document(DECISIONS_COLLECTION, decision)
        .await
        .unwrap();
}

#[tokio::test]
async fn job_recovery_retries_the_fenced_tenant() {
    let (state, store, decision) = fenced().await;
    let (status, body) = post(&state, "/jobs/recover").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(state.jobs.health().is_err());
    let reason = state.jobs.pause_reason("default").unwrap_or_default();
    assert!(
        reason.contains("could not be recovered") && reason.contains("/api/admin/jobs/recover"),
        "{reason}"
    );

    repair(&store, &decision).await;
    let (status, body) = post(&state, "/jobs/recover").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(state.tenant_recovery.failed().is_empty());
    assert_eq!(state.jobs.pause_reason("default"), None);
    state.jobs.health().unwrap();
    state.promotions.health().unwrap();
    state.jobs.shutdown().await;
}

/// The promotion recover route needs a signed-in Admin, so it is called
/// directly with one.
async fn admin(state: &mut AppState) -> User {
    let auth = Arc::new(
        cognigraph_auth::AuthProvider::new(Arc::new(NativeBackend::new()))
            .await
            .unwrap(),
    );
    state.auth = Some(auth.clone());
    auth.create_user("fence-admin", "fence-password", Role::Admin)
        .await
        .unwrap()
}

async fn recover_promotions(state: &AppState, admin: &User) -> Result<serde_json::Value, AppError> {
    crate::routes::promotions::recover(State(state.clone()), Some(Extension(admin.clone())))
        .await
        .map(|json| json.0)
}

#[tokio::test]
async fn promotion_recovery_retries_the_fenced_tenant() {
    let (mut state, store, decision) = fenced().await;
    let admin = admin(&mut state).await;
    let error = recover_promotions(&state, &admin).await.unwrap_err();
    assert!(
        matches!(
            error.0,
            cognigraph_core::CogniGraphError::UnreadableRecord(_)
        ),
        "{error:?}"
    );
    assert!(state.promotions.health().is_err());

    repair(&store, &decision).await;
    let body = recover_promotions(&state, &admin).await.unwrap();
    assert_eq!(body["healthy"], true, "{body}");
    assert!(state.tenant_recovery.failed().is_empty());
    state.jobs.health().unwrap();
    state.promotions.health().unwrap();
    state.jobs.shutdown().await;
}
