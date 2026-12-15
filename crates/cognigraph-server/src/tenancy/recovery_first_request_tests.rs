//! The first request to a tenant whose recovery startup deferred runs that
//! recovery during admission, whatever the request asks: a preview sent
//! first already finds the catalog and the promotion heads repaired. A
//! preview itself writes nothing, as the second one shows.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use cognigraph_auth::{Role, Scope};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::isolation_tests::{Disk, plant, start, two_tenants};
use super::recover_at_startup;
use crate::auth_middleware::{ScopePolicy, check};
use crate::jobs::{JOB_CATALOG_COLLECTION, JOBS_COLLECTION, JobActor, JobKind};
use crate::promotions::{HEADS_COLLECTION, scoped_key};
use crate::state::AppState;

const SECRET: &str = "first-request-test-secret";

/// The Admin routes behind the admission middleware the server uses.
fn admin(state: &AppState) -> Router {
    let policy = ScopePolicy {
        read: Scope::Admin,
        write: Scope::Admin,
    };
    crate::routes::admin::router()
        .route_layer(axum::middleware::from_fn_with_state(
            (state.clone(), policy),
            check,
        ))
        .with_state(state.clone())
}

async fn preview(state: &AppState, token: &str) -> (StatusCode, Value) {
    let request = Request::post("/jobs/recover")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"dry_run": true}"#))
        .unwrap();
    let response = admin(state).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn rows(store: &NativeBackend, collection: &str) -> Vec<Value> {
    store.list_documents(collection, None, None).await.unwrap()
}

/// Job records, catalog rows and promotion heads of the tenant.
async fn durable(store: &NativeBackend) -> [Vec<Value>; 3] {
    [
        rows(store, JOBS_COLLECTION).await,
        rows(store, JOB_CATALOG_COLLECTION).await,
        rows(store, HEADS_COLLECTION).await,
    ]
}

/// `tbad` with one finished job and no pending work.
async fn finished_job(control: &Arc<NativeBackend>, disk: &Disk, incarnation: &str) {
    let space = json!({"_key": "pharma", "id": "pharma", "entities": [], "relation_rules": []});
    plant(disk, "tbad", "space_types", space).await;
    let state = start(control, disk).await;
    let id = state
        .jobs
        .submit(
            state.clone(),
            "tbad".into(),
            incarnation.into(),
            JobActor::request(None),
            "first-request",
            JobKind::ConstructEvaluate,
            json!({"space_type": "pharma", "eval": {"space_id": "pharma", "expected": [], "forbidden": []}}),
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    for _ in 0..1000 {
        let job = state.jobs.get("tbad", incarnation, &id).await.unwrap();
        if job.status.terminal() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    state.jobs.shutdown().await;
    // This start recovers the tenant, counts no work and clears its marker.
    let state = start(control, disk).await;
    recover_at_startup(&state).await.unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_preview_follows_the_deferred_recovery_and_a_second_writes_nothing() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (incarnation, _) = two_tenants(&control, &disk).await;
    finished_job(&control, &disk, &incarnation).await;

    // A catalog row went missing and a head has no decision behind it.
    let store = disk.store("tbad");
    let [jobs, catalog, _] = durable(&store).await;
    assert_eq!((jobs.len(), catalog.len()), (1, 1));
    let row = catalog[0]["_key"].as_str().unwrap().to_string();
    store
        .delete_document(JOB_CATALOG_COLLECTION, &row)
        .await
        .unwrap();
    let orphan = scoped_key("tbad", &incarnation, "h", "orphan");
    plant(&disk, "tbad", HEADS_COLLECTION, json!({"_key": orphan})).await;

    let state = start(&control, &disk)
        .await
        .with_jwt(SECRET.to_string(), 3600);
    recover_at_startup(&state).await.unwrap();
    assert!(state.tenant_recovery.deferred().contains(&"tbad".into()));
    let [_, missing, heads] = durable(&store).await;
    assert_eq!(
        (missing.len(), heads.len()),
        (0, 1),
        "startup wrote nothing"
    );

    let auth = state.auth.clone().unwrap();
    let user = auth
        .create_user_in("tbad-admin", "password", Role::Admin, "tbad")
        .await
        .unwrap();
    let token = cognigraph_auth::jwt::issue(&user, 0, SECRET, 3600);

    // Admission recovers the tenant; the preview then has nothing to list.
    let nothing = json!({"dry_run": true, "count": 0, "jobs": []});
    assert_eq!(
        preview(&state, &token).await,
        (StatusCode::OK, nothing.clone())
    );
    let [jobs_after, repaired, heads] = durable(&store).await;
    assert_eq!(jobs_after, jobs);
    assert_eq!(repaired.len(), 1, "the catalog row is back: {repaired:?}");
    assert_eq!(repaired[0]["_key"], catalog[0]["_key"]);
    assert_eq!(repaired[0]["job"], catalog[0]["job"]);
    assert!(heads.is_empty(), "the orphan head is gone: {heads:?}");
    assert!(!state.tenant_recovery.deferred().contains(&"tbad".into()));

    // The same damage again: no later preview repairs it.
    store
        .delete_document(JOB_CATALOG_COLLECTION, &row)
        .await
        .unwrap();
    store
        .create_document(HEADS_COLLECTION, json!({"_key": orphan}))
        .await
        .unwrap();
    let damaged = durable(&store).await;
    assert_eq!(preview(&state, &token).await, (StatusCode::OK, nothing));
    assert_eq!(durable(&store).await, damaged);
    state.jobs.shutdown().await;
}
