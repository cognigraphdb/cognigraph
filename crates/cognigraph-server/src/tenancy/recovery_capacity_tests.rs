//! A tenant-store pool with no free slot delays a tenant's recovery. It says
//! nothing about the tenant's records, so it never fences the tenant.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use cognigraph_auth::{Role, Scope};
use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::json;
use tower::ServiceExt;

use super::isolation_tests::{Disk, plant, start, two_tenants};
use super::{PoolLimits, TenantRegistry, TenantScoped, ensure_recovered, recover_at_startup};
use crate::auth_middleware::{ScopePolicy, check};
use crate::jobs::{JobActor, JobKind, JobManager};
use crate::state::AppState;

const SECRET: &str = "recovery-capacity-test-secret";

/// A process whose pool holds one tenant store.
async fn one_slot(control: &Arc<NativeBackend>, disk: &Disk) -> AppState {
    let mut state = start(control, disk).await;
    let stores = disk.clone();
    let registry = TenantRegistry::new(
        // The pool closes a store only when it holds the last handle, so it
        // gets one of its own for each opening.
        Box::new(move |tenant| {
            let store = stores.store(tenant);
            Ok(Arc::new(TenantScoped::new(tenant.into(), store)) as Arc<dyn GraphBackend>)
        }),
        None,
    );
    let registry = Arc::new(registry.with_limits(PoolLimits {
        max_open: 1,
        idle: None,
    }));
    let mut routed = AppState::new_shared(Arc::new(super::RoutedBackend::new(registry.clone())));
    routed.auth = state.auth.take();
    routed.tenant_registry = Some(registry);
    routed
}

async fn submit(state: &AppState, tenant: &str, incarnation: &str) -> String {
    let eval = json!({"space_type": "pharma", "eval": {"space_id": "pharma", "expected": [], "forbidden": []}});
    let kind = JobKind::ConstructEvaluate;
    let actor = JobActor::request(None);
    let (owner, incarnation) = (tenant.to_string(), incarnation.to_string());
    let submitted = state
        .jobs
        .submit(
            state.clone(),
            owner,
            incarnation,
            actor,
            "capacity",
            kind,
            eval,
        )
        .await;
    submitted.unwrap().job.header.id
}

async fn finished(state: &AppState, tenant: &str, incarnation: &str, id: &str) -> bool {
    for _ in 0..400 {
        // The read itself can meet a full pool.
        if let Ok(job) = state.jobs.get(tenant, incarnation, id).await
            && job.status.terminal()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

async fn seed(disk: &Disk, tenant: &str) {
    let space = json!({"_key": "pharma", "id": "pharma", "entities": [], "relation_rules": []});
    plant(disk, tenant, "space_types", space).await;
}

fn unfenced(state: &AppState, tenant: &str) {
    assert!(!state.jobs.tenant_paused(tenant));
    assert!(state.tenant_recovery.failed().is_empty());
    assert!(state.promotions.ensure_mutations_healthy(tenant).is_ok());
    state.jobs.health().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_request_that_meets_a_full_pool_is_answered_429_and_may_be_repeated() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    two_tenants(&control, &disk).await;
    let state = one_slot(&control, &disk)
        .await
        .with_jwt(SECRET.to_string(), 3600);
    let auth = state.auth.clone().unwrap();
    auth.pending_work_complete().await.unwrap();
    recover_at_startup(&state).await.unwrap();
    assert!(state.tenant_recovery.deferred().contains(&"tbad".into()));

    let user = auth
        .create_user_in("tbad-admin", "password", Role::Admin, "tbad")
        .await
        .unwrap();
    let token = cognigraph_auth::jwt::issue(&user, 0, SECRET, 3600);
    let policy = ScopePolicy {
        read: Scope::Admin,
        write: Scope::Admin,
    };
    let guard = axum::middleware::from_fn_with_state((state.clone(), policy), check);
    let app: Router = crate::routes::admin::router()
        .route_layer(guard)
        .with_state(state.clone());
    let ask = || async {
        let request = Request::get("/jobs/status")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request).await.unwrap().status()
    };

    // A request of another tenant holds the only store.
    let pin = state
        .tenant_registry
        .as_ref()
        .unwrap()
        .store("tgood")
        .unwrap();
    assert_eq!(ask().await, StatusCode::TOO_MANY_REQUESTS);
    unfenced(&state, "tbad");
    assert!(state.tenant_recovery.deferred().contains(&"tbad".into()));

    drop(pin);
    assert_eq!(ask().await, StatusCode::OK);
    unfenced(&state, "tbad");
    assert!(!state.tenant_recovery.deferred().contains(&"tbad".into()));
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_job_read_that_meets_a_full_pool_leaves_the_job_system_healthy() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, _) = two_tenants(&control, &disk).await;
    let before = start(&control, &disk).await;
    before.jobs.pause_worker_claims();
    seed(&disk, "tbad").await;
    let id = submit(&before, "tbad", &bad).await;
    before.jobs.shutdown().await;

    let state = one_slot(&control, &disk).await;
    state.jobs.pause_worker_claims();
    let registry = state.tenant_registry.clone().unwrap();
    let pin = registry.store("tgood").unwrap();
    // The read of a promotion's source job records what it finds wrong.
    let refused = state
        .jobs
        .checked_promotion_evaluation_source("tbad", &bad, &id)
        .await;
    assert!(refused.is_err(), "the pool has no free slot");
    unfenced(&state, "tbad");
    let refused = state.jobs.reconcile("tbad", &bad, true, 10, None).await;
    assert!(
        matches!(refused, Err(CogniGraphError::CapacityExceeded(_))),
        "{refused:?}"
    );
    unfenced(&state, "tbad");
    unfenced(&state, "tgood");
    drop(pin);
    assert!(state.jobs.get("tbad", &bad, &id).await.is_ok());
    state.jobs.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_step_that_holds_the_pool_delays_another_tenants_recovery() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (incarnation, good) = two_tenants(&control, &disk).await;
    seed(&disk, "tgood").await;
    let state = one_slot(&control, &disk).await;
    let auth = state.auth.clone().unwrap();
    auth.pending_work_complete().await.unwrap();
    recover_at_startup(&state).await.unwrap();
    state.jobs.claimed.arm();
    let id = submit(&state, "tgood", &good).await;
    state.jobs.claimed.wait().await;

    let refused = ensure_recovered(&state, "tbad", &incarnation).await;
    assert!(
        matches!(refused, Err(CogniGraphError::CapacityExceeded(_))),
        "{refused:?}"
    );
    unfenced(&state, "tbad");
    state.jobs.claimed.release();
    assert!(finished(&state, "tgood", &good, &id).await);
    for _ in 0..200 {
        if ensure_recovered(&state, "tbad", &incarnation).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!state.tenant_recovery.deferred().contains(&"tbad".into()));
    unfenced(&state, "tbad");
    state.jobs.shutdown().await;
}

/// Two tenants left queued work behind, and at the next start another store
/// takes the only slot.
async fn startup(markers_complete: bool) {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, good) = two_tenants(&control, &disk).await;
    let before = start(&control, &disk).await;
    before.jobs.pause_worker_claims();
    let mut ids = Vec::new();
    for (tenant, incarnation) in [("tbad", &bad), ("tgood", &good)] {
        seed(&disk, tenant).await;
        ids.push(submit(&before, tenant, incarnation).await);
    }
    before.jobs.shutdown().await;
    let auth = before.auth.clone().unwrap();
    if markers_complete {
        auth.pending_work_complete().await.unwrap();
    } else {
        // An older version wrote these jobs without a marker.
        for tenant in ["tbad", "tgood"] {
            auth.clear_pending_work(tenant).await.unwrap();
        }
    }

    let state = one_slot(&control, &disk).await;
    let registry = state.tenant_registry.clone().unwrap();
    let pin = registry.store("default").unwrap();
    let recovered = recover_at_startup(&state).await.unwrap();
    assert!(recovered.iter().all(|(tenant, _)| tenant == "default"));
    for tenant in ["tbad", "tgood"] {
        unfenced(&state, tenant);
    }
    let marked = auth.pending_work().await.unwrap().expect("complete");
    assert!(marked.contains("tbad") && marked.contains("tgood"));
    drop(pin);
    // No request asks for either tenant.
    assert!(finished(&state, "tbad", &bad, &ids[0]).await);
    assert!(finished(&state, "tgood", &good, &ids[1]).await);
    for tenant in ["tbad", "tgood"] {
        unfenced(&state, tenant);
    }
    state.jobs.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn marked_work_that_found_no_store_at_startup_runs_without_a_request() {
    startup(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_start_without_markers_keeps_the_work_it_could_not_recover() {
    startup(false).await;
}

#[tokio::test]
async fn a_store_that_cannot_be_opened_still_fences() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (incarnation, _) = two_tenants(&control, &disk).await;
    let mut state = start(&control, &disk).await;
    let broken = Arc::new(TenantRegistry::new(
        Box::new(|_| Err(CogniGraphError::BackendError("damaged file".into()))),
        None,
    ));
    let auth = state.auth.take();
    let mut state = AppState::new_shared(Arc::new(super::RoutedBackend::new(broken.clone())));
    state.auth = auth;
    state.tenant_registry = Some(broken);
    state.tenant_recovery.defer("tbad", &incarnation);
    assert_eq!(
        JobManager::tenant_incarnation(&state, "tbad")
            .await
            .unwrap(),
        incarnation
    );
    ensure_recovered(&state, "tbad", &incarnation)
        .await
        .unwrap();
    assert!(state.jobs.tenant_paused("tbad"));
    assert_eq!(state.tenant_recovery.failed(), ["tbad"]);
}

#[tokio::test]
async fn deferred_suspended_work_still_limits_admission() {
    for limit in [1, 10] {
        check_deferred_admission(limit).await;
    }
}

async fn check_deferred_admission(limit: usize) {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, good) = two_tenants(&control, &disk).await;
    let before = start(&control, &disk).await;
    seed(&disk, "tbad").await;
    seed(&disk, "tgood").await;
    let prior = submit(&before, "tgood", &good).await;
    assert!(finished(&before, "tgood", &good, &prior).await);
    before.jobs.pause_worker_claims();
    let old = submit(&before, "tbad", &bad).await;
    before.jobs.shutdown().await;
    let auth = before.auth.clone().unwrap();
    auth.pending_work_complete().await.unwrap();
    auth.set_tenant_status("tbad", cognigraph_auth::TenantStatus::Suspended)
        .await
        .unwrap();
    let state = one_slot(&control, &disk).await;
    state.jobs.configure_governance(limit, limit, 86_400, 100);
    state.jobs.pause_worker_claims();
    let registry = state.tenant_registry.clone().unwrap();
    let pin = registry.store("tgood").unwrap();
    recover_at_startup(&state).await.unwrap();
    ensure_recovered(&state, "tgood", &good).await.unwrap();
    assert!(state.tenant_recovery.deferred().contains(&"tbad".into()));
    assert!(state.jobs.tenant_paused("tbad"));
    assert_eq!(submit(&state, "tgood", &good).await, prior);
    let submit_fresh = || {
        state.jobs.submit(
            state.clone(),
            "tgood".into(),
            good.clone(),
            JobActor::request(None),
            "fresh",
            JobKind::ConstructEvaluate,
            json!({"space_type":"pharma","eval":{"space_id":"pharma","expected":[],"forbidden":[]}}),
        )
    };
    use axum::response::IntoResponse;
    let err = submit_fresh().await.expect_err("admitted before counting");
    assert!(err.to_string().contains("startup recovery"));
    let response = crate::error::AppError(err).into_response();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["retry-after"], "1");
    drop(pin);
    ensure_recovered(&state, "tbad", &bad).await.unwrap();
    if limit == 1 {
        assert!(matches!(
            submit_fresh().await,
            Err(CogniGraphError::CapacityExceeded(_))
        ));
        state
            .jobs
            .cancel("tbad", &bad, &old, JobActor::request(None), None)
            .await
            .unwrap();
    }
    assert!(!submit_fresh().await.unwrap().replayed);
    assert!(submit_fresh().await.unwrap().replayed);
    state.jobs.shutdown().await;
}

#[path = "replay_pool_tests.rs"]
mod replay_pool_tests;
