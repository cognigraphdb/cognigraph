//! Startup recovers only the tenants marked as holding recoverable work and
//! defers the rest to their first admission; without complete markers (a
//! control store from an older version) it recovers every tenant once and
//! then declares the markers complete.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cognigraph_auth::AuthProvider;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::{RecoveryLedger, TenantRegistry, ensure_recovered, recover_at_startup};
use crate::jobs::{JobActor, JobKind};
use crate::state::AppState;

/// Tenant stores that outlive one "process": every registry built over the
/// same `Disk` gets the same in-memory store per tenant, as files would.
#[derive(Clone, Default)]
struct Disk(Arc<Mutex<HashMap<String, Arc<NativeBackend>>>>);

impl Disk {
    fn registry(&self) -> Arc<TenantRegistry> {
        let disk = self.0.clone();
        Arc::new(TenantRegistry::new(
            Box::new(move |tenant| {
                let store = disk
                    .lock()
                    .unwrap()
                    .entry(tenant.to_string())
                    .or_insert_with(|| Arc::new(NativeBackend::new()))
                    .clone();
                Ok(store as Arc<dyn GraphBackend>)
            }),
            None,
        ))
    }
}

/// One "process": a fresh job manager, registry and ledger over the shared
/// control store and tenant stores.
async fn start(control: &Arc<NativeBackend>, disk: &Disk) -> AppState {
    let registry = disk.registry();
    let mut state = AppState::new_shared(Arc::new(super::RoutedBackend::new(registry.clone())));
    state.tenant_registry = Some(registry);
    state.auth = Some(Arc::new(AuthProvider::new(control.clone()).await.unwrap()));
    state.tenant_recovery = Arc::new(RecoveryLedger::default());
    state
}

fn open(state: &AppState) -> Vec<String> {
    let mut names = state.tenant_registry.as_ref().unwrap().open_tenants();
    names.sort();
    names
}

async fn tenants(control: &Arc<NativeBackend>, count: usize) -> Vec<String> {
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    let mut names = Vec::new();
    for i in 0..count {
        let name = format!("t{i:03}");
        auth.create_tenant(&name, None).await.unwrap();
        names.push(name);
    }
    names
}

async fn incarnation(state: &AppState, tenant: &str) -> String {
    crate::jobs::JobManager::tenant_incarnation(state, tenant)
        .await
        .unwrap()
}

#[tokio::test]
async fn startup_opens_only_the_marked_tenants_and_defers_the_rest() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let names = tenants(&control, 60).await;
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    auth.pending_work_complete().await.unwrap();
    auth.mark_pending_work("t007").await.unwrap();
    auth.mark_pending_work("t042").await.unwrap();

    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    assert_eq!(open(&state), ["t007", "t042"]);
    let mut deferred = state.tenant_recovery.deferred();
    deferred.sort();
    assert_eq!(deferred.len(), 59, "58 unmarked tenants and the default");
    assert!(deferred.contains(&"default".to_string()));
    assert!(!deferred.contains(&"t007".to_string()));
    // Recovered without recoverable work: the markers are cleared.
    assert_eq!(auth.pending_work().await.unwrap(), Some(Default::default()));
    assert_eq!(names.len(), 60);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_control_store_without_complete_markers_recovers_every_tenant_once() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    tenants(&control, 5).await;
    let first = start(&control, &disk).await;
    recover_at_startup(&first).await.unwrap();
    assert_eq!(
        open(&first),
        ["default", "t000", "t001", "t002", "t003", "t004"]
    );
    assert!(first.tenant_recovery.deferred().is_empty());
    let auth = first.auth.clone().unwrap();
    assert_eq!(auth.pending_work().await.unwrap(), Some(Default::default()));
    first.jobs.shutdown().await;

    let second = start(&control, &disk).await;
    recover_at_startup(&second).await.unwrap();
    assert!(open(&second).is_empty(), "{:?}", open(&second));
    second.jobs.shutdown().await;
}

#[tokio::test]
async fn queued_work_marks_its_tenant_and_is_recovered_at_the_next_start() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    tenants(&control, 3).await;
    AuthProvider::new(control.clone())
        .await
        .unwrap()
        .pending_work_complete()
        .await
        .unwrap();
    let first = start(&control, &disk).await;
    recover_at_startup(&first).await.unwrap();
    assert!(open(&first).is_empty());

    let acme = incarnation(&first, "t001").await;
    ensure_recovered(&first, "t001", &acme).await.unwrap();
    first.jobs.pause_worker_claims();
    first
        .tenant_registry
        .as_ref()
        .unwrap()
        .store("t001")
        .unwrap()
        .create_document(
            "space_types",
            json!({"_key": "pharma", "id": "pharma", "entities": [], "relation_rules": []}),
        )
        .await
        .unwrap();
    let submitted = first
        .jobs
        .submit(
            first.clone(),
            "t001".into(),
            acme.clone(),
            JobActor::request(None),
            "queued-across-restart",
            JobKind::ConstructEvaluate,
            json!({"space_type": "pharma", "eval": {"space_id": "pharma", "expected": [], "forbidden": []}}),
        )
        .await
        .unwrap();
    let auth = first.auth.clone().unwrap();
    assert_eq!(
        auth.pending_work().await.unwrap(),
        Some(["t001".to_string()].into())
    );
    first.jobs.shutdown().await;

    let second = start(&control, &disk).await;
    let recovered = recover_at_startup(&second).await.unwrap();
    assert_eq!(open(&second), ["t001"]);
    assert_eq!(recovered, [("t001".to_string(), 1)]);
    assert_eq!(
        auth.pending_work().await.unwrap(),
        Some(["t001".to_string()].into()),
        "the tenant still holds work"
    );
    assert!(
        second
            .jobs
            .get("t001", &acme, &submitted.job.id)
            .await
            .is_ok()
    );
    second.jobs.shutdown().await;
}

#[tokio::test]
async fn a_deferred_tenant_is_recovered_once_on_first_admission() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    tenants(&control, 2).await;
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    auth.pending_work_complete().await.unwrap();
    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    assert!(open(&state).is_empty());

    let t000 = incarnation(&state, "t000").await;
    ensure_recovered(&state, "t000", &t000).await.unwrap();
    assert_eq!(open(&state), ["t000"]);
    assert!(
        !state
            .tenant_recovery
            .deferred()
            .contains(&"t000".to_string())
    );
    // A second admission does not recover again (the worker check would
    // refuse a second recovery while jobs run).
    ensure_recovered(&state, "t000", &t000).await.unwrap();

    // A tenant deleted and recreated under the same name since startup has a
    // new incarnation with nothing to recover from the old one.
    ensure_recovered(&state, "t001", "another-incarnation")
        .await
        .unwrap();
    assert_eq!(open(&state), ["t000"]);
    assert!(
        !state
            .tenant_recovery
            .deferred()
            .contains(&"t001".to_string())
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn suspended_tenants_are_fenced_at_startup_even_when_deferred() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    tenants(&control, 2).await;
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    auth.pending_work_complete().await.unwrap();
    auth.set_tenant_status("t001", cognigraph_auth::TenantStatus::Suspended)
        .await
        .unwrap();
    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    assert!(open(&state).is_empty());
    assert!(state.jobs.tenant_paused("t001"));
    assert!(!state.jobs.tenant_paused("t000"));
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn the_first_admitted_request_recovers_and_opens_only_its_tenant() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use axum::routing::get;
    use cognigraph_auth::{Role, Scope};
    use tower::ServiceExt;

    use crate::auth_middleware::{ScopePolicy, check};

    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    tenants(&control, 20).await;
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    auth.pending_work_complete().await.unwrap();
    let user = auth
        .create_user_in("reader", "synthetic-password", Role::Viewer, "t013")
        .await
        .unwrap();
    let state = start(&control, &disk)
        .await
        .with_jwt("recovery-test-secret".into(), 3600);
    recover_at_startup(&state).await.unwrap();
    assert!(open(&state).is_empty());
    assert_eq!(state.tenant_recovery.deferred().len(), 21);

    let token = cognigraph_auth::jwt::issue(&user, 0, "recovery-test-secret", 3600);
    let app = Router::new()
        .route("/", get(|| async { StatusCode::OK }))
        .route_layer(axum::middleware::from_fn_with_state(
            (
                state.clone(),
                ScopePolicy {
                    read: Scope::DocumentsRead,
                    write: Scope::DocumentsWrite,
                },
            ),
            check,
        ));
    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(
                Request::get("/")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(open(&state), ["t013"]);
    assert_eq!(state.tenant_recovery.deferred().len(), 20);
    assert!(
        !state
            .tenant_recovery
            .deferred()
            .contains(&"t013".to_string())
    );
    state.jobs.shutdown().await;
}
