//! The job manager's `std` locks recover after a panic poisoned them: every
//! section under them is a single collection operation or a sequence with
//! nothing that can panic between its steps, so the data they hold is
//! consistent and later submissions, status reads and cancellations are
//! answered with it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use super::*;

/// Panic while holding `lock`, which poisons it.
fn poison<T>(lock: &Mutex<T>) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _held = lock.lock().unwrap();
        panic!("poison the lock");
    }));
    assert!(lock.is_poisoned());
}

fn poison_every_lock(jobs: &JobManager) {
    poison(&jobs.scheduler);
    poison(&jobs.scheduled);
    poison(&jobs.active_jobs);
    poison(&jobs.paused_tenants);
    poison(&jobs.importing_tenants);
    poison(&jobs.collection_errors);
    poison(&jobs.data_errors);
    poison(&jobs.catalog_errors);
    poison(&jobs.last_reconciliation);
    poison(&jobs.stranded);
}

async fn submit(state: &AppState, key: &str) -> Result<Submission, CogniGraphError> {
    state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            key,
            JobKind::ConstructEvaluate,
            eval_input("poison"),
        )
        .await
}

#[tokio::test]
async fn submissions_status_and_cancellation_are_answered_after_every_job_lock_is_poisoned() {
    let state = seeded().await;
    state.jobs.configure_governance(10, 1, 86_400, 100);
    state.jobs.pause_worker_claims();
    let first = submit(&state, "poison-first").await.unwrap();
    poison_every_lock(&state.jobs);

    // The slot counted before the panic still counts: a replay is answered,
    // new work is refused for capacity.
    assert!(submit(&state, "poison-first").await.unwrap().replayed);
    assert!(matches!(
        submit(&state, "poison-second").await,
        Err(CogniGraphError::CapacityExceeded(_))
    ));
    let status = state
        .jobs
        .operator_status(&state, "default", "default")
        .await
        .unwrap();
    assert_eq!(status["queue"]["active"], 1);
    assert_eq!(status["catalog"]["ready"], true);
    assert!(state.jobs.metrics_text().contains("scope=\"tenant\"} 1"));
    assert!(state.jobs.health().is_ok());

    state
        .jobs
        .cancel(
            "default",
            "default",
            &first.job.id,
            JobActor::request(None),
            Some("free capacity".into()),
        )
        .await
        .unwrap();
    let second = submit(&state, "poison-second").await.unwrap();
    assert!(!second.replayed);
    let status = state
        .jobs
        .operator_status(&state, "default", "default")
        .await
        .unwrap();
    assert_eq!(status["queue"]["active"], 1);
}
