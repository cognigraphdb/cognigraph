//! An import the store refuses changes nothing, so promotions and jobs go on.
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
use crate::test_faults::FaultyBackend;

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
    let documents = json!({"x": {"_id": "notes/y"}});
    let notes = json!({"type": "document", "documents": documents});
    import(state, json!({"notes": notes})).await
}

async fn import(state: &AppState, collections: Value) -> StatusCode {
    let app = router()
        .with_state(state.clone())
        .layer(Extension(admin_user()));
    let snapshot = json!({"collections": collections});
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

#[tokio::test]
async fn an_import_the_store_refuses_leaves_promotions_and_jobs_available() {
    let state = seeded().await;
    let email = |name: &str, unique: bool| {
        serde_json::from_value(json!({
            "index_type": "persistent", "fields": ["email"],
            "unique": unique, "sparse": false, "name": name
        }))
        .unwrap()
    };
    let taken = json!({"_key": "a", "email": "x@example.com"});
    state
        .backend
        .create_document("people", taken)
        .await
        .unwrap();
    state
        .backend
        .ensure_index("people", &email("people_email", true))
        .await
        .unwrap();
    let before = state.backend.export_snapshot().await.unwrap();
    let definition: cognigraph_core::IndexDef = email("people_email", false);
    for people in [
        // The unique value is taken.
        json!({"type": "document", "documents": {"b": {"email": "x@example.com"}}}),
        // The collection exists with the other type.
        json!({"type": "edge", "documents": {}}),
        // Another index has this name.
        json!({"type": "document", "documents": {}, "indexes": [definition]}),
    ] {
        let status = import(&state, json!({"people": people.clone()})).await;
        assert!(status.is_client_error(), "{people}: {status}");
        state
            .promotions
            .ensure_mutations_healthy("default")
            .unwrap();
        assert!(!state.jobs.tenant_paused("default"), "{people}");
    }
    submit(&state, "after-refusals").await.unwrap();
    let after = state.backend.export_snapshot().await.unwrap();
    assert_eq!(
        after["collections"]["people"],
        before["collections"]["people"]
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn an_import_that_fails_validation_after_the_commit_still_fences() {
    let store = Arc::new(FaultyBackend::new(NativeBackend::new()));
    let state = AppState::new_shared(store.clone());
    let key = crate::promotions::scoped_key("default", "default", "d", "corrupt");
    // It parses, so only the validation of the whole set refuses it.
    let invalid = json!({
        "_key": key, "id": "corrupt", "schema_version": 1, "digest_algorithm": "sha256",
        "tenant": "default", "tenant_incarnation": "default",
        "target": {"space_type": "pharma", "channel": "production"},
        "action": "promote", "actor": {"user_key": "a", "username": "a", "role": "admin"},
        "reason": "synthetic", "created_at_ms": 1, "idempotency_key_hash": "", "request_digest": "",
        "decision_digest": "", "evidence_id": "missing", "evidence_digest": "",
        "policy_digest": "", "gate_assessment_digest": ""
    });
    serde_json::from_value::<crate::promotions::PromotionDecision>(invalid.clone()).unwrap();
    store.insert_with_next_import(crate::promotions::DECISIONS_COLLECTION, invalid);
    let notes = json!({"type": "document", "documents": {"x": {"text": "stored"}}});
    let status = import(&state, json!({"notes": notes})).await;
    assert!(!status.is_success(), "{status}");
    let stored = store.get_document("notes", "x").await.unwrap();
    assert!(stored.is_some(), "the failure came after the commit");
    assert!(
        state
            .promotions
            .ensure_mutations_healthy("default")
            .is_err()
    );
    assert!(state.jobs.tenant_paused("default"));
    state.jobs.shutdown().await;
}

/// 400, 401 and 403 tell a client that nothing was stored. A governance key
/// that the checks after the commit refuse is therefore a conflict, also
/// where a request with the same fault gets one of those.
#[tokio::test]
async fn a_refusal_after_the_commit_is_always_a_conflict() {
    use crate::governance::{GOVERNANCE_KEYS_COLLECTION, GovernanceKeyRecord};
    use cognigraph_governance::{KeyPurpose, SigningKeyMaterial};
    for (role, principal) in [("editor", "author"), ("admin", "")] {
        let store = Arc::new(FaultyBackend::new(NativeBackend::new()));
        let state = AppState::new_shared(store.clone());
        let root = SigningKeyMaterial::generate(KeyPurpose::TrustRoot).unwrap();
        let root = root.verification_key().unwrap();
        state
            .promotions
            .configure_governance_root(Some(&root.public_key))
            .unwrap();
        let key = SigningKeyMaterial::generate(KeyPurpose::PolicyAuthor).unwrap();
        let signature = json!({
            "schema_version": 1, "algorithm": "ed25519", "key_id": "", "statement_digest": "", "signature": ""
        });
        let record = json!({
            "_key": crate::promotions::scoped_key("default", "default", "gk", "k"),
            "schema_version": 1, "digest_algorithm": crate::promotions::DIGEST_ALGORITHM, "tenant": "default",
            "tenant_incarnation": "default", "registration_id": "k", "principal_id": principal,
            "subject_user_key": "a", "verification_key": key.verification_key().unwrap(),
            "public_key_digest": "", "not_before_ms": 1, "not_after_ms": null, "signed_at_ms": 1,
            "root_key_id": root.key_id, "root_signature": signature,
            "possession_signature": signature, "registered_at_ms": 1,
            "registered_by": {"user_key": "a", "username": "a", "role": role},
            "idempotency_key_hash": "", "request_digest": "", "registration_digest": ""
        });
        let mut record: GovernanceKeyRecord = serde_json::from_value(record).unwrap();
        record.registration_digest =
            crate::promotions::record_digest(&record, "registration_digest").unwrap();
        let record = serde_json::to_value(record).unwrap();
        store.insert_with_next_import(GOVERNANCE_KEYS_COLLECTION, record);
        let notes = json!({"type": "document", "documents": {"x": {"text": "stored"}}});
        let status = import(&state, json!({"notes": notes})).await;
        let stored = store.get_document("notes", "x").await.unwrap();
        assert!(stored.is_some(), "the failure came after the commit");
        assert_eq!(status, StatusCode::CONFLICT, "{role} {principal:?}");
        state.jobs.shutdown().await;
    }
}
