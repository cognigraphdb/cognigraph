//! A repair that counted no recoverable work must not clear the pending-work
//! marker of a job admitted since. A fenced tenant is repaired and its
//! recovery is held between the count of zero and the clear; a retry or a new
//! submission is sent meanwhile. Whatever the order, a restart with no tenant
//! traffic must find the job, and run it once.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cognigraph_auth::TENANT_WORK_COLLECTION;
use cognigraph_core::CollectionType;
use serde_json::json;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::super::recovery_retry_tests::{
    Disk, Ending, TENANT, a_finished_job, marked, open, retry, start, wait_terminal,
};
use super::{ensure_recovered, recover_at_startup, retry_failed_recovery};
use crate::jobs::{JOBS_COLLECTION, JobActor, JobKind, JobRecord, JobStatus, RetryMode};
use crate::state::AppState;
use crate::test_faults::FaultyBackend;

/// Stops a recovery once, until released.
#[derive(Default)]
pub(super) struct Hold {
    armed: AtomicBool,
    reached: Notify,
    release: Notify,
}

impl Hold {
    pub(super) async fn wait(&self) {
        if self.armed.swap(false, Ordering::AcqRel) {
            self.reached.notify_one();
            self.release.notified().await;
        }
    }
}

/// A process whose tenant holds one canceled job and was fenced by an
/// unreadable record that has since been repaired. Worker claims are paused.
async fn a_repaired_tenant() -> (Arc<FaultyBackend>, Disk, AppState, String, String) {
    let (control, disk, incarnation, id) = a_finished_job(Ending::Canceled).await;
    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    let store = state
        .tenant_registry
        .as_ref()
        .unwrap()
        .store(TENANT)
        .unwrap();
    store
        .ensure_collection(JOBS_COLLECTION, CollectionType::Document)
        .await
        .unwrap();
    store
        .create_document(
            JOBS_COLLECTION,
            json!({"_key": "broken", "status": "succeeded"}),
        )
        .await
        .unwrap();
    ensure_recovered(&state, TENANT, &incarnation)
        .await
        .unwrap();
    assert_eq!(state.tenant_recovery.failed(), [TENANT]);
    assert_eq!(marked(&state).await, [TENANT], "a failed recovery marks");
    store
        .delete_document(JOBS_COLLECTION, "broken")
        .await
        .unwrap();
    state.jobs.pause_worker_claims();
    (control, disk, state, incarnation, id)
}

/// Start the repair and wait until it has counted no work.
async fn repair_held_before_the_clear(
    state: &AppState,
    incarnation: &str,
) -> JoinHandle<cognigraph_core::Result<()>> {
    let hold = &state.tenant_recovery.before_clear;
    hold.armed.store(true, Ordering::Release);
    let repair = tokio::spawn({
        let (state, incarnation) = (state.clone(), incarnation.to_string());
        async move {
            retry_failed_recovery(&state, TENANT, &incarnation)
                .await
                .map(|_| ())
        }
    });
    tokio::time::timeout(Duration::from_secs(5), hold.reached.notified())
        .await
        .expect("the repair never counted zero jobs");
    repair
}

/// Send `admission` while the repair is held, finish the repair, then restart
/// with no request for the tenant: the job is recovered, and runs once.
async fn admitted_during_the_repair<F, A>(admission: A)
where
    F: Future<Output = JobRecord> + Send + 'static,
    A: FnOnce(AppState, String, String) -> F,
{
    let (control, disk, state, incarnation, canceled) = a_repaired_tenant().await;
    let repair = repair_held_before_the_clear(&state, &incarnation).await;
    let mut admitted = tokio::spawn(admission(state.clone(), incarnation.clone(), canceled));
    // Either the job is admitted during the pause or it waits for the repair;
    // both are allowed, so the repair is released after a moment.
    let early = tokio::time::timeout(Duration::from_millis(200), &mut admitted).await;
    state.tenant_recovery.before_clear.release.notify_one();
    repair.await.unwrap().unwrap();
    let job = match early {
        Ok(job) => job.unwrap(),
        Err(_) => admitted.await.unwrap(),
    };
    assert_eq!(job.status, JobStatus::Queued);
    assert!(state.tenant_recovery.failed().is_empty());
    assert_eq!(
        marked(&state).await,
        [TENANT],
        "the queued job keeps its tenant marked"
    );
    state.jobs.shutdown().await;

    let next = start(&control, &disk).await;
    assert_eq!(
        recover_at_startup(&next).await.unwrap(),
        [(TENANT.to_string(), 1)],
        "the job is recovered at startup"
    );
    assert_eq!(open(&next), [TENANT]);
    let done = wait_terminal(&next, &incarnation, &job.id).await;
    assert_eq!(done.status, JobStatus::Succeeded, "{:?}", done.error);
    let starts = done.events.iter().filter(|event| event.event == "started");
    assert_eq!(starts.count(), 1, "{:?}", done.events);
    next.jobs.shutdown().await;

    // Nothing is left for the start after that.
    let last = start(&control, &disk).await;
    assert_eq!(
        recover_at_startup(&last).await.unwrap(),
        [(TENANT.to_string(), 0)]
    );
    assert!(marked(&last).await.is_empty());
    last.jobs.shutdown().await;
}

#[tokio::test]
async fn a_job_retried_during_a_repair_is_recovered_after_a_quiet_restart() {
    admitted_during_the_repair(|state, incarnation, id| async move {
        retry(
            &state,
            &incarnation,
            &id,
            "retry-in-repair",
            RetryMode::Restart,
        )
        .await
        .unwrap()
    })
    .await;
}

#[tokio::test]
async fn a_job_submitted_during_a_repair_is_recovered_after_a_quiet_restart() {
    admitted_during_the_repair(|state, incarnation, _| async move {
        state
            .jobs
            .submit(
                state.clone(),
                TENANT.into(),
                incarnation,
                JobActor::request(None),
                "submitted-in-repair",
                JobKind::ConstructEvaluate,
                json!({"space_type": "pharma", "eval": {"space_id": "pharma", "expected": [], "forbidden": []}}),
            )
            .await
            .unwrap()
            .job
    })
    .await;
}

/// Control: a repair that meets no new work clears the marker, and the next
/// start leaves the tenant for its first request.
#[tokio::test]
async fn a_repair_with_no_work_clears_the_marker() {
    let (control, disk, state, incarnation, _) = a_repaired_tenant().await;
    let repair = repair_held_before_the_clear(&state, &incarnation).await;
    state.tenant_recovery.before_clear.release.notify_one();
    repair.await.unwrap().unwrap();
    assert!(state.tenant_recovery.failed().is_empty());
    assert!(marked(&state).await.is_empty());
    state.jobs.shutdown().await;

    let next = start(&control, &disk).await;
    recover_at_startup(&next).await.unwrap();
    assert!(open(&next).is_empty(), "the tenant is deferred");
    next.jobs.shutdown().await;
}

/// Control: a marker that cannot be cleared is an error of the repair, not a
/// failed job recovery, and stays for the next start; the repair can be sent
/// again after the outage.
#[tokio::test]
async fn a_marker_that_cannot_be_cleared_stays() {
    let (control, _disk, state, incarnation, _) = a_repaired_tenant().await;
    control.fail_writes(TENANT_WORK_COLLECTION);
    let error = retry_failed_recovery(&state, TENANT, &incarnation)
        .await
        .unwrap_err();
    assert!(
        matches!(error, cognigraph_core::CogniGraphError::ConnectionError(_)),
        "{error:?}"
    );
    assert!(
        !error.to_string().contains("recovery failed"),
        "the jobs themselves were recovered: {error}"
    );
    state.jobs.health().unwrap();
    assert_eq!(marked(&state).await, [TENANT]);
    assert_eq!(state.tenant_recovery.failed(), [TENANT]);

    control.restore_writes(TENANT_WORK_COLLECTION);
    retry_failed_recovery(&state, TENANT, &incarnation)
        .await
        .unwrap();
    assert!(marked(&state).await.is_empty());
    assert!(state.tenant_recovery.failed().is_empty());
    state.jobs.shutdown().await;
}
