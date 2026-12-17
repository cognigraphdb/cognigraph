//! A retried job makes its tenant hold recoverable work again: the retry
//! marks the tenant in the control store before the queued record is
//! written, so a restart with no tenant traffic recovers the job instead of
//! deferring the tenant until its next request. A marker that cannot be
//! written refuses the retry, leaves the job as it was and returns the
//! capacity the retry reserved.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cognigraph_auth::{AuthProvider, TENANT_WORK_COLLECTION};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::{RecoveryLedger, TenantRegistry, ensure_recovered, recover_at_startup};
use crate::jobs::{JobActor, JobKind, JobManager, JobRecord, JobStatus, RetryMode};
use crate::state::AppState;
use crate::test_faults::FaultyBackend;

pub(super) const TENANT: &str = "t001";

/// Tenant stores that outlive one "process", as files would.
#[derive(Clone, Default)]
pub(super) struct Disk(Arc<Mutex<HashMap<String, Arc<NativeBackend>>>>);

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

/// One "process" over the shared control store and tenant stores.
pub(super) async fn start(control: &Arc<FaultyBackend>, disk: &Disk) -> AppState {
    let registry = disk.registry();
    let mut state = AppState::new_shared(Arc::new(super::RoutedBackend::new(registry.clone())));
    state.tenant_registry = Some(registry);
    state.auth = Some(Arc::new(AuthProvider::new(control.clone()).await.unwrap()));
    state.tenant_recovery = Arc::new(RecoveryLedger::default());
    state
}

pub(super) fn open(state: &AppState) -> Vec<String> {
    let mut names = state.tenant_registry.as_ref().unwrap().open_tenants();
    names.sort();
    names
}

pub(super) async fn marked(state: &AppState) -> Vec<String> {
    let markers = state.auth.as_ref().unwrap().pending_work().await.unwrap();
    markers.expect("markers are complete").into_iter().collect()
}

pub(super) async fn wait_terminal(state: &AppState, incarnation: &str, id: &str) -> JobRecord {
    for _ in 0..500 {
        let job = state.jobs.get(TENANT, incarnation, id).await.unwrap();
        if job.status.terminal() {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    panic!("job did not finish")
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Ending {
    Failed,
    Canceled,
}

/// A store whose only job ended `ending` and whose tenant marker was then
/// cleared by a restart: returns the control store, the tenant stores, the
/// tenant's incarnation and the job id.
pub(super) async fn a_finished_job(ending: Ending) -> (Arc<FaultyBackend>, Disk, String, String) {
    let control = Arc::new(FaultyBackend::default());
    let disk = Disk::default();
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    auth.create_tenant(TENANT, None).await.unwrap();
    auth.pending_work_complete().await.unwrap();

    let first = start(&control, &disk).await;
    recover_at_startup(&first).await.unwrap();
    let incarnation = JobManager::tenant_incarnation(&first, TENANT)
        .await
        .unwrap();
    ensure_recovered(&first, TENANT, &incarnation)
        .await
        .unwrap();
    let store = first
        .tenant_registry
        .as_ref()
        .unwrap()
        .store(TENANT)
        .unwrap();
    if matches!(ending, Ending::Canceled) {
        first.jobs.pause_worker_claims();
    }
    store
        .create_document(
            "space_types",
            json!({"_key": "pharma", "id": "pharma", "entities": [], "relation_rules": []}),
        )
        .await
        .unwrap();
    if matches!(ending, Ending::Failed) {
        // The worker panics on this job, which fails it.
        first.jobs.panic_worker_once();
    }
    let submitted = first
        .jobs
        .submit(
            first.clone(),
            TENANT.into(),
            incarnation.clone(),
            JobActor::request(None),
            "retried-across-restart",
            JobKind::ConstructEvaluate,
            json!({"space_type": "pharma", "eval": {"space_id": "pharma", "expected": [], "forbidden": []}}),
        )
        .await
        .unwrap();
    let id = submitted.job.id.clone();
    let ended = match ending {
        Ending::Canceled => {
            first
                .jobs
                .cancel(TENANT, &incarnation, &id, JobActor::request(None), None)
                .await
                .unwrap()
                .job
        }
        Ending::Failed => wait_terminal(&first, &incarnation, &id).await,
    };
    let expected = match ending {
        Ending::Failed => JobStatus::Failed,
        Ending::Canceled => JobStatus::Canceled,
    };
    assert_eq!(ended.status, expected, "{:?}", ended.error);
    first.jobs.shutdown().await;

    // The restart finds only a finished job and clears the marker.
    let second = start(&control, &disk).await;
    assert_eq!(
        recover_at_startup(&second).await.unwrap(),
        [(TENANT.to_string(), 0)]
    );
    assert!(marked(&second).await.is_empty());
    second.jobs.shutdown().await;
    (control, disk, incarnation, id)
}

pub(super) async fn retry(
    state: &AppState,
    incarnation: &str,
    id: &str,
    key: &str,
    mode: RetryMode,
) -> Result<JobRecord, cognigraph_core::CogniGraphError> {
    state
        .jobs
        .retry(
            state.clone(),
            TENANT,
            incarnation,
            id,
            JobActor::request(None),
            key,
            mode,
            None,
        )
        .await
        .map(|retried| retried.job)
}

/// Retry with the worker paused, restart with no tenant traffic, and check
/// the retried job is recovered at startup.
async fn retried_work_survives_a_quiet_restart(ending: Ending, mode: RetryMode) {
    let (control, disk, incarnation, id) = a_finished_job(ending).await;

    let third = start(&control, &disk).await;
    recover_at_startup(&third).await.unwrap();
    assert!(open(&third).is_empty(), "the unmarked tenant is deferred");
    ensure_recovered(&third, TENANT, &incarnation)
        .await
        .unwrap();
    third.jobs.pause_worker_claims();
    let retried = retry(&third, &incarnation, &id, "retry-once", mode)
        .await
        .unwrap();
    assert_eq!(retried.status, JobStatus::Queued);
    assert_eq!(
        marked(&third).await,
        [TENANT],
        "{ending:?} {mode:?}: a retried job marks its tenant"
    );
    // The same retry again is a replay and changes nothing.
    let replayed = retry(&third, &incarnation, &id, "retry-once", mode)
        .await
        .unwrap();
    assert_eq!(replayed.status, JobStatus::Queued);
    assert_eq!(
        replayed.events.len(),
        retried.events.len(),
        "a replay adds no event"
    );
    third.jobs.shutdown().await;

    // A restart with no request for the tenant recovers the queued job.
    let fourth = start(&control, &disk).await;
    assert_eq!(
        recover_at_startup(&fourth).await.unwrap(),
        [(TENANT.to_string(), 1)],
        "{ending:?} {mode:?}: the retried job is recovered at startup"
    );
    assert_eq!(open(&fourth), [TENANT]);
    assert!(
        !fourth
            .tenant_recovery
            .deferred()
            .contains(&TENANT.to_string())
    );
    fourth.jobs.shutdown().await;
}

#[tokio::test]
async fn a_failed_job_retried_in_resume_mode_is_recovered_after_a_quiet_restart() {
    retried_work_survives_a_quiet_restart(Ending::Failed, RetryMode::Resume).await;
}

#[tokio::test]
async fn a_failed_job_retried_in_restart_mode_is_recovered_after_a_quiet_restart() {
    retried_work_survives_a_quiet_restart(Ending::Failed, RetryMode::Restart).await;
}

#[tokio::test]
async fn a_canceled_job_retried_in_resume_mode_is_recovered_after_a_quiet_restart() {
    retried_work_survives_a_quiet_restart(Ending::Canceled, RetryMode::Resume).await;
}

#[tokio::test]
async fn a_canceled_job_retried_in_restart_mode_is_recovered_after_a_quiet_restart() {
    retried_work_survives_a_quiet_restart(Ending::Canceled, RetryMode::Restart).await;
}

#[tokio::test]
async fn a_retry_whose_marker_cannot_be_written_changes_nothing() {
    let (control, disk, incarnation, id) = a_finished_job(Ending::Canceled).await;
    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    ensure_recovered(&state, TENANT, &incarnation)
        .await
        .unwrap();
    state.jobs.pause_worker_claims();
    // One active job at a time: a reservation the refused retry kept would
    // refuse the retry that follows.
    state
        .auth
        .as_ref()
        .unwrap()
        .set_tenant_quotas(TENANT, Some(json!({ "max_active_jobs": 1 })))
        .await
        .unwrap();

    let before = state.jobs.get(TENANT, &incarnation, &id).await.unwrap();
    control.fail_writes(TENANT_WORK_COLLECTION);
    let refused = retry(
        &state,
        &incarnation,
        &id,
        "retry-after-outage",
        RetryMode::Restart,
    )
    .await;
    assert!(refused.is_err(), "{refused:?}");
    let unchanged = state.jobs.get(TENANT, &incarnation, &id).await.unwrap();
    assert_eq!(unchanged.status, JobStatus::Canceled);
    assert_eq!(
        unchanged.events.len(),
        before.events.len(),
        "no retry event"
    );
    assert_eq!(
        unchanged.updated_at_ms, before.updated_at_ms,
        "the record is unchanged"
    );
    control.restore_writes(TENANT_WORK_COLLECTION);
    assert!(marked(&state).await.is_empty());

    // The refused retry gave its reservation back: another job fits the
    // one-job quota (and is canceled again to make room).
    let other = state
        .jobs
        .submit(
            state.clone(),
            TENANT.into(),
            incarnation.clone(),
            JobActor::request(None),
            "another-job",
            JobKind::ConstructEvaluate,
            json!({"space_type": "pharma", "eval": {"space_id": "pharma", "expected": [], "forbidden": []}}),
        )
        .await
        .expect("the refused retry released its capacity");
    state
        .jobs
        .cancel(
            TENANT,
            &incarnation,
            &other.job.id,
            JobActor::request(None),
            None,
        )
        .await
        .unwrap();

    let retried = retry(
        &state,
        &incarnation,
        &id,
        "retry-after-outage",
        RetryMode::Restart,
    )
    .await
    .unwrap();
    assert_eq!(retried.status, JobStatus::Queued);
    assert_eq!(marked(&state).await, [TENANT]);
    state.jobs.shutdown().await;

    let next = start(&control, &disk).await;
    assert_eq!(
        recover_at_startup(&next).await.unwrap(),
        [(TENANT.to_string(), 1)]
    );
    next.jobs.shutdown().await;
}
