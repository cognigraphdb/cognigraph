//! One tenant whose durable work cannot be recovered does not stop the
//! server: startup and first-admission recovery fence that tenant (promotion
//! mutations latched, durable jobs refused, degraded health) and the other
//! tenants are served. A retry after the repair lifts the fences.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cognigraph_auth::AuthProvider;
use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::{
    RecoveryLedger, TenantRegistry, ensure_recovered, recover_at_startup, retry_failed_recovery,
};
use crate::jobs::{JOBS_COLLECTION, JobActor, JobKind};
use crate::promotions::{DECISIONS_COLLECTION, scoped_key};
use crate::state::AppState;

/// Tenant stores that outlive one "process".
#[derive(Clone, Default)]
pub(super) struct Disk(Arc<Mutex<HashMap<String, Arc<NativeBackend>>>>);

impl Disk {
    pub(super) fn store(&self, tenant: &str) -> Arc<NativeBackend> {
        self.0
            .lock()
            .unwrap()
            .entry(tenant.to_string())
            .or_insert_with(|| Arc::new(NativeBackend::new()))
            .clone()
    }

    /// Lose the tenant's store, as a retired file would be.
    #[cfg(feature = "enterprise")]
    pub(super) fn erase(&self, tenant: &str) {
        self.0.lock().unwrap().remove(tenant);
    }

    fn registry(&self) -> Arc<TenantRegistry> {
        let disk = self.clone();
        Arc::new(TenantRegistry::new(
            Box::new(move |tenant| Ok(disk.store(tenant) as Arc<dyn GraphBackend>)),
            None,
        ))
    }
}

pub(super) async fn start(control: &Arc<NativeBackend>, disk: &Disk) -> AppState {
    let registry = disk.registry();
    let mut state = AppState::new_shared(Arc::new(super::RoutedBackend::new(registry.clone())));
    state.tenant_registry = Some(registry);
    state.auth = Some(Arc::new(AuthProvider::new(control.clone()).await.unwrap()));
    state.tenant_recovery = Arc::new(RecoveryLedger::default());
    state
}

/// Two tenants, `tbad` and `tgood`, with their incarnations.
pub(super) async fn two_tenants(control: &Arc<NativeBackend>, disk: &Disk) -> (String, String) {
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    auth.create_tenant("tbad", None).await.unwrap();
    auth.create_tenant("tgood", None).await.unwrap();
    let probe = start(control, disk).await;
    let bad = crate::jobs::JobManager::tenant_incarnation(&probe, "tbad")
        .await
        .unwrap();
    let good = crate::jobs::JobManager::tenant_incarnation(&probe, "tgood")
        .await
        .unwrap();
    probe.jobs.shutdown().await;
    (bad, good)
}

pub(super) async fn plant(disk: &Disk, tenant: &str, collection: &str, doc: Value) {
    let store = disk.store(tenant);
    store
        .ensure_collection(collection, CollectionType::Document)
        .await
        .unwrap();
    store.create_document(collection, doc).await.unwrap();
}

/// A decision record that does not deserialize.
async fn corrupt_decision(disk: &Disk, incarnation: &str) {
    let key = scoped_key("tbad", incarnation, "d", "corrupt");
    plant(
        disk,
        "tbad",
        DECISIONS_COLLECTION,
        json!({"_key": key, "garbage": true}),
    )
    .await;
}

/// A job record that does not deserialize.
pub(super) async fn corrupt_job(disk: &Disk) {
    plant(
        disk,
        "tbad",
        JOBS_COLLECTION,
        json!({"_key": "broken", "status": "succeeded"}),
    )
    .await;
}

async fn submit(
    state: &AppState,
    disk: &Disk,
    tenant: &str,
    incarnation: &str,
) -> cognigraph_core::Result<()> {
    disk.store(tenant)
        .create_document(
            "space_types",
            json!({"_key": format!("s-{}", rand_suffix()), "id": "pharma", "entities": [], "relation_rules": []}),
        )
        .await
        .ok();
    state
        .jobs
        .submit(
            state.clone(),
            tenant.into(),
            incarnation.into(),
            JobActor::request(None),
            &format!("submit-{tenant}-{}", rand_suffix()),
            JobKind::ConstructEvaluate,
            json!({"space_type": "pharma", "eval": {"space_id": "pharma", "expected": [], "forbidden": []}}),
        )
        .await
        .map(|_| ())
}

fn rand_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

#[tokio::test]
async fn a_tenant_whose_promotion_recovery_fails_is_latched_and_the_others_start() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, good) = two_tenants(&control, &disk).await;
    corrupt_decision(&disk, &bad).await;

    let state = start(&control, &disk).await;
    let recovered = recover_at_startup(&state).await.unwrap();
    assert!(
        recovered.iter().any(|(tenant, _)| tenant == "tgood"),
        "{recovered:?}"
    );
    assert_eq!(state.tenant_recovery.failed(), ["tbad"]);
    let health = state.promotions.health().unwrap_err();
    assert!(
        health.contains("tbad") && !health.contains("tgood"),
        "{health}"
    );
    assert!(state.promotions.ensure_mutations_healthy("tbad").is_err());
    state.promotions.ensure_mutations_healthy("tgood").unwrap();
    // Requests are still admitted for both tenants.
    ensure_recovered(&state, "tbad", &bad).await.unwrap();
    ensure_recovered(&state, "tgood", &good).await.unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_tenant_whose_job_recovery_fails_is_fenced_and_the_others_start() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, good) = two_tenants(&control, &disk).await;
    corrupt_job(&disk).await;

    let state = start(&control, &disk).await;
    state.jobs.pause_worker_claims();
    recover_at_startup(&state).await.unwrap();
    assert_eq!(state.tenant_recovery.failed(), ["tbad"]);
    // Its unrecovered work stays marked for the next start.
    let marked = state.auth.as_ref().unwrap().pending_work().await.unwrap();
    assert_eq!(marked, Some(["tbad".to_string()].into()));
    let health = state.jobs.health().unwrap_err();
    // The fence has its own entry, beside any data error the list recorded.
    assert!(
        health.contains("tenant `tbad` recovery:") && !health.contains("tgood"),
        "{health}"
    );
    assert!(submit(&state, &disk, "tbad", &bad).await.is_err());
    submit(&state, &disk, "tgood", &good).await.unwrap();
    // The promotion side of the fenced tenant recovered on its own.
    state.promotions.ensure_mutations_healthy("tbad").unwrap();
    state.jobs.shutdown().await;
}

/// A store outage during promotion recovery fences the tenant too (a read
/// failure does not latch by itself), and the error stays an outage.
#[tokio::test]
async fn a_store_outage_during_recovery_fences_the_tenant() {
    let control = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    auth.create_tenant("tbad", None).await.unwrap();
    auth.create_tenant("tgood", None).await.unwrap();
    let faulty = Arc::new(crate::test_faults::FaultyBackend::default());
    faulty.fail_lists(DECISIONS_COLLECTION);
    let good = Arc::new(NativeBackend::new());
    let registry = {
        let (faulty, good) = (faulty.clone(), good.clone());
        Arc::new(TenantRegistry::new(
            Box::new(move |tenant| {
                Ok(if tenant == "tbad" {
                    faulty.clone() as Arc<dyn GraphBackend>
                } else {
                    good.clone() as Arc<dyn GraphBackend>
                })
            }),
            None,
        ))
    };
    let mut state = AppState::new_shared(Arc::new(super::RoutedBackend::new(registry.clone())));
    state.tenant_registry = Some(registry);
    state.auth = Some(Arc::new(auth));
    state.tenant_recovery = Arc::new(RecoveryLedger::default());

    recover_at_startup(&state).await.unwrap();
    assert_eq!(state.tenant_recovery.failed(), ["tbad"]);
    assert!(state.promotions.ensure_mutations_healthy("tbad").is_err());
    state.promotions.ensure_mutations_healthy("tgood").unwrap();
    let bad = crate::jobs::JobManager::tenant_incarnation(&state, "tbad")
        .await
        .unwrap();
    let error = retry_failed_recovery(&state, "tbad", &bad)
        .await
        .unwrap_err();
    assert!(
        matches!(error, cognigraph_core::CogniGraphError::ConnectionError(_)),
        "{error:?}"
    );
    state.jobs.shutdown().await;
}

/// A deleted tenant leaves no fence for a new tenant of the same name.
#[tokio::test]
async fn retiring_a_tenant_drops_its_fence() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    two_tenants(&control, &disk).await;
    corrupt_job(&disk).await;
    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    assert!(state.jobs.health().is_err());
    state.jobs.pause_tenant("tbad").await;
    state.jobs.retire_tenant("tbad");
    state.jobs.health().unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_deferred_tenant_whose_recovery_fails_is_fenced_and_still_admitted() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, _) = two_tenants(&control, &disk).await;
    AuthProvider::new(control.clone())
        .await
        .unwrap()
        .pending_work_complete()
        .await
        .unwrap();
    corrupt_job(&disk).await;

    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    assert!(
        state
            .tenant_recovery
            .deferred()
            .contains(&"tbad".to_string())
    );
    ensure_recovered(&state, "tbad", &bad).await.unwrap();
    assert_eq!(state.tenant_recovery.failed(), ["tbad"]);
    assert!(
        state.tenant_recovery.deferred().is_empty()
            || !state
                .tenant_recovery
                .deferred()
                .contains(&"tbad".to_string())
    );
    assert!(state.jobs.health().unwrap_err().contains("tbad"));
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_retry_after_the_repair_lifts_the_fences() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, _) = two_tenants(&control, &disk).await;
    corrupt_job(&disk).await;
    corrupt_decision(&disk, &bad).await;

    let state = start(&control, &disk).await;
    state.jobs.pause_worker_claims();
    recover_at_startup(&state).await.unwrap();
    assert_eq!(state.tenant_recovery.failed(), ["tbad"]);
    // Still broken: the retry fails and the fences stay.
    assert!(retry_failed_recovery(&state, "tbad", &bad).await.is_err());
    assert!(state.jobs.health().is_err() && state.promotions.health().is_err());

    let store = disk.store("tbad");
    store
        .delete_document(JOBS_COLLECTION, "broken")
        .await
        .unwrap();
    store
        .delete_document(
            DECISIONS_COLLECTION,
            &scoped_key("tbad", &bad, "d", "corrupt"),
        )
        .await
        .unwrap();
    retry_failed_recovery(&state, "tbad", &bad).await.unwrap();
    assert!(state.tenant_recovery.failed().is_empty());
    state.jobs.health().unwrap();
    state.promotions.health().unwrap();
    submit(&state, &disk, "tbad", &bad).await.unwrap();
    state.jobs.shutdown().await;
}

/// A suspended tenant stays paused when its fence is lifted.
#[tokio::test]
async fn lifting_the_fence_does_not_resume_a_suspended_tenant() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, _) = two_tenants(&control, &disk).await;
    corrupt_job(&disk).await;
    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    state.jobs.pause_tenant("tbad").await;
    disk.store("tbad")
        .delete_document(JOBS_COLLECTION, "broken")
        .await
        .unwrap();
    retry_failed_recovery(&state, "tbad", &bad).await.unwrap();
    assert!(state.jobs.tenant_paused("tbad"));
    state.jobs.shutdown().await;
}
