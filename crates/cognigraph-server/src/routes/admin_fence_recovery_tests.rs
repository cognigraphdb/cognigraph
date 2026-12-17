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
    post_body(state, path, "{}").await
}

async fn post_body(state: &AppState, path: &str, body: &str) -> (StatusCode, serde_json::Value) {
    let response = router()
        .with_state(state.clone())
        .oneshot(
            Request::post(path)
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
async fn busy_promotion_retry_keeps_both_routes_transient() {
    let store = Arc::new(NativeBackend::new());
    let decision = scoped_key("default", "default", "d", "corrupt");
    store
        .ensure_collection(DECISIONS_COLLECTION, CollectionType::Document)
        .await
        .unwrap();
    store
        .create_document(
            DECISIONS_COLLECTION,
            json!({"_key":decision,"garbage":true}),
        )
        .await
        .unwrap();
    let mut state = AppState::new_shared(store.clone());
    crate::tenancy::recover_at_startup(&state).await.unwrap();
    let admin = admin(&mut state).await;
    let failure = state.tenant_recovery.failure("default", "default").unwrap();
    state.jobs.health().unwrap();
    state.jobs.pretend_running(Some("default"));
    assert_eq!(post(&state, "/jobs/recover").await.0, StatusCode::CONFLICT);
    assert!(matches!(
        recover_promotions(&state, &admin).await.unwrap_err().0,
        cognigraph_core::CogniGraphError::DocumentConflict(_)
    ));
    assert_eq!(
        state.tenant_recovery.failure("default", "default").unwrap(),
        failure
    );
    state.jobs.health().unwrap();
    assert_eq!(state.jobs.pause_reason("default"), None);
    state.jobs.pretend_running(None);
    store
        .delete_document(DECISIONS_COLLECTION, &decision)
        .await
        .unwrap();
    recover_promotions(&state, &admin).await.unwrap();
    assert!(state.tenant_recovery.failed().is_empty());
    state.jobs.shutdown().await;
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

/// A dry run never retries the recovery of a fenced tenant, before or after
/// the repair: it is refused and the fences stay until the apply call.
#[tokio::test]
async fn a_dry_run_of_a_fenced_tenant_is_refused() {
    let (state, store, decision) = fenced().await;
    for repaired in [false, true] {
        if repaired {
            repair(&store, &decision).await;
        }
        let (status, body) = post_body(&state, "/jobs/recover", r#"{"dry_run": true}"#).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(state.tenant_recovery.failed(), ["default"]);
        assert!(state.jobs.health().is_err());
        assert!(state.promotions.health().is_err());
    }
    let (status, body) = post(&state, "/jobs/recover").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = post_body(&state, "/jobs/recover", r#"{"dry_run": true}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["dry_run"], true, "{body}");
    state.jobs.health().unwrap();
    state.jobs.shutdown().await;
}

/// A successful import validates the promotion records and rebuilds the job
/// queue, so it ends a failed recovery like the recover routes do. While the
/// promotion authority is still degraded, that part stays reported.
#[tokio::test]
async fn an_import_that_lifts_the_job_fence_ends_the_failed_recovery() {
    for degraded in [false, true] {
        let (state, store, decision) = fenced().await;
        repair(&store, &decision).await;
        if !degraded {
            // The latch the unreadable decision left is lifted on its own.
            let manager = &state.promotions;
            manager.recover_tenant("default", "default").await.unwrap();
        }
        assert!(state.jobs.tenant_paused("default"));
        let response = router()
            .with_state(state.clone())
            .layer(Extension(User {
                username: "admin".into(),
                role: Role::Admin,
                tenant: "default".into(),
                key: "admin".into(),
            }))
            .oneshot(
                Request::post("/import")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"collections":{}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!state.jobs.tenant_paused("default"));
        state.jobs.health().unwrap();

        let (status, body) = post_body(&state, "/jobs/recover", r#"{"dry_run": true}"#).await;
        if degraded {
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            let message = body["error"].as_str().unwrap();
            assert!(!message.contains(JOBS_COLLECTION), "{message}");
            assert!(message.contains(DECISIONS_COLLECTION), "{message}");
            assert!(state.promotions.health().is_err());
        } else {
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(state.tenant_recovery.failed().is_empty());
        }
        state.jobs.shutdown().await;
    }
}

/// A decision that parses but is not what was signed: 409 on both routes,
/// whether or not startup fenced the tenant for it.
#[tokio::test]
async fn divergent_authority_answers_409_on_both_routes() {
    let key = scoped_key("default", "default", "d", "divergent");
    let decision = |role: &str| {
        json!({
            "_key": key, "id": "divergent", "schema_version": 1, "digest_algorithm": "sha256",
            "tenant": "default", "tenant_incarnation": "default",
            "target": {"space_type": "pharma", "channel": "production"},
            "action": "promote", "actor": {"user_key": "a", "username": "a", "role": role},
            "reason": "synthetic", "created_at_ms": 1, "idempotency_key_hash": "",
            "request_digest": "", "decision_digest": "", "evidence_id": "missing",
            "evidence_digest": "", "policy_digest": "", "gate_assessment_digest": ""
        })
    };
    for role in ["admin", "editor"] {
        for fenced in [false, true] {
            let store = Arc::new(NativeBackend::new());
            store
                .create_document(DECISIONS_COLLECTION, decision(role))
                .await
                .unwrap();
            let mut state = AppState::new_shared(store);
            if fenced {
                crate::tenancy::recover_at_startup(&state).await.unwrap();
                assert_eq!(state.tenant_recovery.failed(), ["default"]);
                let (status, body) = post(&state, "/jobs/recover").await;
                assert_eq!(status, StatusCode::CONFLICT, "{role}: {body}");
            }
            let admin = admin(&mut state).await;
            let error = recover_promotions(&state, &admin).await.unwrap_err();
            let error = axum::response::IntoResponse::into_response(error);
            assert_eq!(error.status(), StatusCode::CONFLICT, "{role}, {fenced}");
            state.jobs.shutdown().await;
        }
    }
}
