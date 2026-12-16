//! The transition from one worker to the next must survive cancellation,
//! early retries, partial recovery and rejected imports.
use super::*;

async fn submit(state: &AppState, key: &str) -> String {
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
        .id
}

async fn canceled_retry(during_handoff: bool) {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.claimed.arm();
    let gate = if during_handoff {
        &jobs.handoff
    } else {
        &jobs.cleanup
    };
    gate.arm();
    let id = submit(&state, "cancel-before-work").await;
    jobs.claimed.wait().await;
    let cancel = jobs
        .cancel("default", "default", &id, JobActor::request(None), None)
        .await
        .unwrap();
    assert_eq!(cancel.job.status, JobStatus::CancelRequested);
    jobs.claimed.release();
    gate.wait().await;
    assert_eq!(wait_terminal(&state, &id).await.status, JobStatus::Canceled);
    let retry = || {
        jobs.retry(
            state.clone(),
            "default",
            "default",
            &id,
            JobActor::request(None),
            "retry-after-cancel",
            RetryMode::Restart,
            None,
        )
    };
    if during_handoff {
        // Once cleanup has started the handoff, retry must wait for
        // removal of the old key, even if the worker has been preempted.
        assert!(jobs.transition_lock.try_lock().is_err());
        let mut pending = Box::pin(retry());
        tokio::select! {
            biased;
            _ = &mut pending => panic!("retry raced past handoff"),
            _ = tokio::task::yield_now()=>{}
        }
        gate.release();
        assert!(!pending.await.unwrap().replayed);
    } else {
        assert_eq!(retry().await.unwrap().job.status, JobStatus::Queued);
        gate.release();
    }
    assert!(retry().await.unwrap().replayed);
    wait_unscheduled(&state).await;
    let done = jobs.get("default", "default", &id).await.unwrap();
    assert_eq!(done.status, JobStatus::Succeeded);
    assert_eq!(done.attempt, 2);
    assert_eq!(done.retry_requests.len(), 1);
    assert!(jobs.active_jobs.lock().unwrap().slots.is_empty());
    assert_eq!(jobs.metrics.dispatches.load(Ordering::Relaxed), 2);
    jobs.shutdown().await;
}

#[tokio::test]
async fn retry_before_cleanup_runs_once() {
    canceled_retry(false).await;
}

#[tokio::test]
async fn retry_during_handoff_runs_once() {
    canceled_retry(true).await;
}

#[tokio::test]
async fn partial_recovery_schedules_earlier_writes() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.pause_worker_claims();
    submit(&state, "interrupted").await;
    submit(&state, "cancel").await;
    wait_unscheduled(&state).await;
    let rows = jobs.list_headers("default").await.unwrap();
    assert_eq!(rows.len(), 2);
    for (row, status) in rows
        .iter()
        .zip([JobStatus::Running, JobStatus::CancelRequested])
    {
        let mut job = jobs.get_raw("default", &row.id).await.unwrap().unwrap();
        job.status = status;
        jobs.save_raw("default", &job).await.unwrap();
    }
    jobs.resume_worker_claims();
    let recover = |preview| jobs.recover_stranded(&state, "default", "default", preview);
    assert_eq!(recover(true).await.unwrap().jobs.len(), 2);
    assert!(jobs.scheduled.lock().unwrap().is_empty());
    jobs.fail_job_record_writes(&[JobStatus::Canceled], usize::MAX);
    assert!(recover(false).await.is_err());
    jobs.stop_failing_job_record_writes();
    assert_eq!(recover(false).await.unwrap().jobs.len(), 1);
    wait_unscheduled(&state).await;
    let rows = jobs.list_headers("default").await.unwrap();
    assert_eq!(rows[0].status, JobStatus::Succeeded);
    assert_eq!(rows[0].recoveries, 1);
    assert_eq!(rows[0].attempt, 1);
    assert_eq!(rows[1].status, JobStatus::Canceled);
    assert!(jobs.active_jobs.lock().unwrap().slots.is_empty());
    assert!(recover(true).await.unwrap().jobs.is_empty());
    jobs.shutdown().await;
}

#[tokio::test]
async fn idle_check_never_publishes_a_speculative_pause() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.claimed.arm();
    let id = submit(&state, "idle-check").await;
    jobs.claimed.wait().await;
    jobs.idle_scan.arm();
    let (idle, paused) = tokio::join!(jobs.pause_tenant_if_idle("default", "default"), async {
        jobs.idle_scan.wait().await;
        let paused = jobs.tenant_paused("default");
        jobs.idle_scan.release();
        paused
    });
    jobs.claimed.release();
    assert!(idle.unwrap().is_none());
    assert!(!paused);
    assert_eq!(
        wait_terminal(&state, &id).await.status,
        JobStatus::Succeeded
    );
    wait_unscheduled(&state).await;
    let pause = jobs
        .pause_tenant_if_idle("default", "default")
        .await
        .unwrap()
        .unwrap();
    assert!(jobs.tenant_paused("default"));
    assert!(
        jobs.pause_tenant_if_idle("default", "default")
            .await
            .unwrap()
            .is_none()
    );
    assert!(jobs.tenant_paused("default"));
    jobs.fence_tenant("default").await;
    jobs.recover_after_import(&state, "default", "default")
        .await
        .unwrap();
    drop(pause);
    assert!(jobs.tenant_paused("default"));
    assert!(
        jobs.pause_tenant_if_idle("default", "default")
            .await
            .unwrap()
            .is_none()
    );
    jobs.resume_tenant("default");
    assert!(!jobs.tenant_paused("default"));
    jobs.shutdown().await;
}
