//! A job whose failure transition cannot be written is retried, logged and,
//! if the store keeps refusing, left stranded in a state an Admin can recover
//! without a restart.

use super::*;

const ALL_WRITES: usize = usize::MAX;

#[tokio::test]
async fn retirement_forgets_only_the_retired_tenants_stranded_jobs() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.fail_job_record_writes(&[JobStatus::Succeeded, JobStatus::Failed], ALL_WRITES);
    for tenant in ["first", "second"] {
        jobs.submit(
            state.clone(),
            tenant.into(),
            "old".into(),
            JobActor::request(None),
            tenant,
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        )
        .await
        .unwrap();
        wait_unscheduled(&state).await;
        jobs.pause_tenant(tenant).await;
        assert_eq!(jobs.stranded_count(tenant), 1);
    }
    jobs.stop_failing_job_record_writes();
    jobs.retire_tenant("first");
    jobs.resume_tenant("first");
    let preview = jobs
        .recover_stranded(&state, "first", "new", true)
        .await
        .unwrap();
    assert!(preview.jobs.is_empty());
    assert_eq!(
        jobs.operator_status(&state, "first", "new").await.unwrap()["stranded_jobs"],
        0
    );
    assert_eq!(jobs.stranded_count("second"), 1);
    jobs.shutdown().await;
}

/// Submit an evaluation while claims are paused, arm the write fault, then
/// let the worker run it.
async fn run_with_faults(
    state: &AppState,
    key: &str,
    failing: &[JobStatus],
    count: usize,
) -> String {
    state.jobs.pause_worker_claims();
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            key,
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        )
        .await
        .unwrap();
    wait_unscheduled(state).await;
    state.jobs.fail_job_record_writes(failing, count);
    state.jobs.resume_worker_claims();
    state
        .jobs
        .recover_tenant(state.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    submission.job.header.id
}

fn holds_slot(state: &AppState, id: &str) -> bool {
    state
        .jobs
        .active_jobs
        .lock()
        .expect("active jobs lock")
        .contains(&("default".into(), "default".into(), id.into()))
}

async fn record(state: &AppState, id: &str) -> JobRecord {
    state.jobs.get("default", "default", id).await.unwrap()
}

async fn stranded_count(state: &AppState) -> u64 {
    state
        .jobs
        .operator_status(state, "default", "default")
        .await
        .unwrap()["stranded_jobs"]
        .as_u64()
        .unwrap()
}

#[tokio::test]
async fn an_unwritable_failure_strands_the_job_until_an_admin_recovers_it() {
    let state = seeded().await;
    let id = run_with_faults(
        &state,
        "stranded-error",
        &[JobStatus::Succeeded, JobStatus::Failed],
        ALL_WRITES,
    )
    .await;
    wait_unscheduled(&state).await;

    // The result checkpoint and every attempt at the failure transition
    // failed: the record still says Running, nothing is scheduled, and the
    // slot is held.
    let stuck = record(&state, &id).await;
    assert_eq!(stuck.status, JobStatus::Running);
    assert!(holds_slot(&state, &id));
    assert!(state.jobs.failure_write_attempts() >= 3);
    assert_eq!(stranded_count(&state).await, 1);

    // While the store still refuses, recovery reports the job and fails.
    assert!(
        state
            .jobs
            .recover_stranded(&state, "default", "default", false)
            .await
            .is_err()
    );
    state.jobs.stop_failing_job_record_writes();

    // A dry run reports without writing.
    let preview = state
        .jobs
        .recover_stranded(&state, "default", "default", true)
        .await
        .unwrap();
    assert_eq!(preview.jobs.len(), 1);
    assert_eq!(preview.jobs[0].id, id);
    assert_eq!(preview.jobs[0].from, JobStatus::Running);
    assert_eq!(preview.jobs[0].to, JobStatus::Failed);
    assert_eq!(record(&state, &id).await.status, JobStatus::Running);

    let applied = state
        .jobs
        .recover_stranded(&state, "default", "default", false)
        .await
        .unwrap();
    assert_eq!(applied.jobs.len(), 1);
    let failed = record(&state, &id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.as_ref().unwrap();
    assert_eq!(error["code"], "execution_failed");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("injected job record write failure"),
        "{error}"
    );
    assert!(!holds_slot(&state, &id));
    assert_eq!(stranded_count(&state).await, 0);

    // The failed job is retryable again, and it now succeeds.
    let retry = state
        .jobs
        .retry(
            state.clone(),
            "default",
            "default",
            &id,
            JobActor::request(None),
            "stranded-error-retry",
            RetryMode::Restart,
            None,
        )
        .await
        .unwrap();
    assert_eq!(retry.job.status, JobStatus::Queued);
    assert_eq!(
        wait_terminal(&state, &id).await.status,
        JobStatus::Succeeded
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn resumed_cancellation_releases_stranded_count() {
    let state = seeded().await;
    state.jobs.panic_worker_once();
    let id = run_with_faults(&state, "resume-panic", &[JobStatus::Failed], ALL_WRITES).await;
    wait_unscheduled(&state).await;
    state
        .jobs
        .cancel("default", "default", &id, JobActor::request(None), None)
        .await
        .unwrap();
    state.jobs.pause_tenant("default").await;
    state.jobs.remember_stranded("other", &id, None);
    state
        .jobs
        .fail_job_record_writes(&[JobStatus::Canceled], ALL_WRITES);
    assert!(
        state
            .jobs
            .resume_and_recover(state.clone(), "default".into(), "default".into())
            .await
            .is_err()
    );
    assert_eq!(record(&state, &id).await.status, JobStatus::CancelRequested);
    assert!(holds_slot(&state, &id));
    assert_eq!(stranded_count(&state).await, 1);
    state.jobs.stop_failing_job_record_writes();
    state
        .jobs
        .resume_and_recover(state.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    assert_eq!(record(&state, &id).await.status, JobStatus::Canceled);
    assert!(!holds_slot(&state, &id));
    assert_eq!(stranded_count(&state).await, 0);
    let preview = state
        .jobs
        .recover_stranded(&state, "default", "default", true)
        .await
        .unwrap();
    assert!(preview.jobs.is_empty());
    assert_eq!(state.jobs.stranded_count("other"), 1);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_panicked_worker_with_an_unwritable_failure_can_be_canceled_through_recovery() {
    let state = seeded().await;
    state.jobs.panic_worker_once();
    let id = run_with_faults(&state, "stranded-panic", &[JobStatus::Failed], ALL_WRITES).await;
    wait_unscheduled(&state).await;
    assert_eq!(record(&state, &id).await.status, JobStatus::Running);
    assert!(holds_slot(&state, &id));

    // Cancel is accepted but no worker will ever finish it.
    let cancel = state
        .jobs
        .cancel("default", "default", &id, JobActor::request(None), None)
        .await
        .unwrap();
    assert_eq!(cancel.job.status, JobStatus::CancelRequested);

    state.jobs.stop_failing_job_record_writes();
    let applied = state
        .jobs
        .recover_stranded(&state, "default", "default", false)
        .await
        .unwrap();
    assert_eq!(applied.jobs.len(), 1);
    assert_eq!(applied.jobs[0].from, JobStatus::CancelRequested);
    assert_eq!(applied.jobs[0].to, JobStatus::Canceled);
    assert_eq!(record(&state, &id).await.status, JobStatus::Canceled);
    assert!(!holds_slot(&state, &id));
    assert_eq!(stranded_count(&state).await, 0);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_failure_write_that_succeeds_on_a_later_attempt_needs_no_recovery() {
    let state = seeded().await;
    // The result checkpoint and the first failure attempt fail; the second
    // failure attempt is written.
    let id = run_with_faults(
        &state,
        "stranded-transient",
        &[JobStatus::Succeeded, JobStatus::Failed],
        2,
    )
    .await;
    let failed = wait_terminal(&state, &id).await;
    wait_unscheduled(&state).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert!(!holds_slot(&state, &id));
    assert_eq!(stranded_count(&state).await, 0);
    assert!(
        state
            .jobs
            .recover_stranded(&state, "default", "default", false)
            .await
            .unwrap()
            .jobs
            .is_empty()
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn recovery_requeues_a_running_record_no_worker_holds_and_leaves_scheduled_work() {
    let state = seeded().await;
    state.jobs.pause_worker_claims();
    let mut ids = Vec::new();
    for key in ["stranded-orphan", "stranded-queued"] {
        ids.push(
            state
                .jobs
                .submit(
                    state.clone(),
                    "default".into(),
                    "default".into(),
                    JobActor::request(None),
                    key,
                    JobKind::ConstructEvaluate,
                    eval_input("pharma"),
                )
                .await
                .unwrap()
                .job
                .header
                .id,
        );
    }
    wait_unscheduled(&state).await;
    // A Running record with no worker and no remembered failure, as a
    // discarded requeue write would leave it.
    let mut orphan = state
        .jobs
        .get_raw("default", &ids[0])
        .await
        .unwrap()
        .unwrap();
    orphan.status = JobStatus::Running;
    state.jobs.save_raw("default", &orphan).await.unwrap();
    // Queued work stays untouched whether or not it is scheduled.
    let report = state
        .jobs
        .recover_stranded(&state, "default", "default", true)
        .await
        .unwrap();
    assert_eq!(report.jobs.len(), 1);
    assert_eq!(report.jobs[0].id, ids[0]);
    assert_eq!(report.jobs[0].to, JobStatus::Queued);

    state.jobs.resume_worker_claims();
    state
        .jobs
        .recover_stranded(&state, "default", "default", false)
        .await
        .unwrap();
    assert_eq!(
        wait_terminal(&state, &ids[0]).await.status,
        JobStatus::Succeeded
    );
    // Recovery scheduled only the orphan; the queued job waits for its own
    // scheduling as before.
    assert_eq!(record(&state, &ids[1]).await.status, JobStatus::Queued);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn recovery_never_touches_a_job_its_worker_still_holds() {
    let state = seeded().await;
    state.jobs.set_cleanup_delay_ms(200);
    let id = run_with_faults(
        &state,
        "stranded-held",
        &[JobStatus::Succeeded, JobStatus::Failed],
        ALL_WRITES,
    )
    .await;
    // While the dispatcher still holds the job it is not stranded.
    for _ in 0..200 {
        if state.jobs.failure_write_attempts() >= 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    assert!(
        state
            .jobs
            .scheduled
            .lock()
            .expect("job schedule lock")
            .contains(&("default".into(), id.clone()))
    );
    state.jobs.stop_failing_job_record_writes();
    assert!(
        state
            .jobs
            .recover_stranded(&state, "default", "default", false)
            .await
            .unwrap()
            .jobs
            .is_empty()
    );
    wait_unscheduled(&state).await;
    state.jobs.shutdown().await;
}
