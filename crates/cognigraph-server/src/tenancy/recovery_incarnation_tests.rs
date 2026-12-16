//! A recorded recovery failure belongs to the tenant incarnation that
//! failed. It is gone once that incarnation is retired or activated again,
//! and a new tenant of the same name never meets it; the failed incarnation
//! itself, and every other failed tenant, stay refused.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::{Json, Router};
use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::super::{CURRENT_TENANT, begin_tenant_deletion, delete_tenant_durably};
use super::isolation_tests::{Disk, corrupt_job, plant, start, two_tenants};
use super::{ensure_recovered, recover_at_startup};
use crate::jobs::{JOBS_COLLECTION, JobManager};
use crate::state::AppState;

async fn post(router: Router, tenant: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = CURRENT_TENANT
        .scope(tenant.into(), router.oneshot(request))
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn preview(state: &AppState, tenant: &str) -> (StatusCode, Value) {
    let admin = crate::routes::admin::router().with_state(state.clone());
    post(admin, tenant, "/jobs/recover", json!({ "dry_run": true })).await
}

async fn set_status(state: &AppState, tenant: &str, status: &str) -> StatusCode {
    let tenants = crate::routes::tenants::router().with_state(state.clone());
    let path = format!("/{tenant}");
    post(tenants, "default", &path, json!({ "status": status }))
        .await
        .0
}

/// `tbad` and `tgood`, both fenced at startup by an unreadable job record.
async fn two_fenced_tenants() -> (Disk, AppState, String) {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, _) = two_tenants(&control, &disk).await;
    corrupt_job(&disk).await;
    let broken = json!({"_key": "broken", "status": "succeeded"});
    plant(&disk, "tgood", JOBS_COLLECTION, broken).await;
    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    assert_eq!(state.tenant_recovery.failed(), ["tbad", "tgood"]);
    assert_eq!(preview(&state, "tbad").await.0, StatusCode::CONFLICT);
    (disk, state, bad)
}

async fn create(state: &AppState, tenant: &str) -> String {
    let _ = crate::routes::tenants::create(
        State(state.clone()),
        Json(crate::routes::tenants::CreateRequest {
            name: tenant.into(),
            quotas: None,
            adopt_existing_store: false,
        }),
    )
    .await
    .unwrap_or_else(|error| panic!("{:?}", error.0));
    JobManager::tenant_incarnation(state, tenant).await.unwrap()
}

/// The new tenant's preview answers, and writes no job or catalog row.
async fn a_fresh_preview_succeeds(state: &AppState, disk: &Disk) {
    let (status, body) = preview(state, "tbad").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"dry_run": true, "count": 0, "jobs": []}));
    let store = disk.store("tbad");
    for collection in store.list_collections().await.unwrap() {
        let rows = store
            .list_documents(&collection.name, None, None)
            .await
            .unwrap();
        assert!(rows.is_empty(), "{}: {rows:?}", collection.name);
    }
}

#[tokio::test]
async fn a_recreated_tenant_does_not_inherit_a_recovery_failure() {
    let (disk, state, old) = two_fenced_tenants().await;
    let auth = state.auth.clone().unwrap();

    // Marked for deletion only: the fenced incarnation is still there.
    let original = begin_tenant_deletion(&state, &auth, "tbad").await.unwrap();
    assert_eq!(state.tenant_recovery.failed(), ["tbad", "tgood"]);

    delete_tenant_durably(&state, &auth, "tbad", original.as_ref())
        .await
        .unwrap();
    disk.erase("tbad");
    assert_eq!(
        state.tenant_recovery.failed(),
        ["tgood"],
        "the retired tenant's failure went with it"
    );

    let new = create(&state, "tbad").await;
    assert_ne!(new, old);
    ensure_recovered(&state, "tbad", &new).await.unwrap();
    state.jobs.health().unwrap_err();
    a_fresh_preview_succeeds(&state, &disk).await;

    // The other failure is untouched.
    let (status, body) = preview(&state, "tgood").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(state.jobs.health().unwrap_err().contains("tgood"));
    state.jobs.shutdown().await;
}

/// The failure is looked up by incarnation, so even an entry that outlived
/// its tenant (a repair that failed after the deletion) is not the new one's.
#[tokio::test]
async fn a_failure_of_another_incarnation_is_not_reported() {
    let (disk, state, _) = two_fenced_tenants().await;
    let auth = state.auth.clone().unwrap();
    // Replaced behind the server's back: nothing retired the entry.
    auth.begin_tenant_deletion("tbad").await.unwrap();
    auth.delete_tenant("tbad").await.unwrap();
    state
        .tenant_registry
        .as_ref()
        .unwrap()
        .retire_store("tbad")
        .unwrap();
    disk.erase("tbad");
    auth.create_tenant("tbad", None).await.unwrap();
    a_fresh_preview_succeeds(&state, &disk).await;
    state.jobs.shutdown().await;
}

/// Activation after a suspension runs the whole recovery, so a success ends
/// the recorded failure, and a failure keeps it.
#[tokio::test]
async fn an_activation_that_recovers_the_tenant_ends_its_failure() {
    let (disk, state, _) = two_fenced_tenants().await;
    assert_eq!(
        set_status(&state, "tbad", "suspended").await,
        StatusCode::OK
    );
    assert!(!set_status(&state, "tbad", "active").await.is_success());
    assert_eq!(state.tenant_recovery.failed(), ["tbad", "tgood"]);
    assert_eq!(preview(&state, "tbad").await.0, StatusCode::CONFLICT);

    let store = disk.store("tbad");
    store
        .ensure_collection(JOBS_COLLECTION, CollectionType::Document)
        .await
        .unwrap();
    store
        .delete_document(JOBS_COLLECTION, "broken")
        .await
        .unwrap();
    assert_eq!(set_status(&state, "tbad", "active").await, StatusCode::OK);
    assert_eq!(state.tenant_recovery.failed(), ["tgood"]);
    let (status, body) = preview(&state, "tbad").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    state.jobs.shutdown().await;
}
