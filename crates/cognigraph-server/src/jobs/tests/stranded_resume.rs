//! Tenant resume after an interrupted durable transition.

use super::*;

#[tokio::test]
async fn resumed_cancellation_releases_stranded_count() {
    let state = seeded().await;
    strand_cancel(&state, "outstanding").await;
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
    assert_active(&state, 0, 0, 2);
    assert!(holds_slot(&state, &id));
    assert_eq!(stranded_count(&state).await, 1);
    state.jobs.stop_failing_job_record_writes();
    state
        .jobs
        .resume_and_recover(state.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    assert_eq!(record(&state, &id).await.status, JobStatus::Canceled);
    assert_active(&state, 0, 0, 1);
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
async fn resumed_running_job_forgets_stranding_only_after_requeue() {
    let state = seeded().await;
    state.jobs.panic_worker_once();
    let id = run_with_faults(&state, "resume-running", &[JobStatus::Failed], ALL_WRITES).await;
    wait_unscheduled(&state).await;
    state.jobs.pause_tenant("default").await;
    state.jobs.remember_stranded("other", &id, None);
    state
        .jobs
        .fail_job_record_writes(&[JobStatus::Queued], ALL_WRITES);
    assert!(
        state
            .jobs
            .resume_and_recover(state.clone(), "default".into(), "default".into())
            .await
            .is_err()
    );
    assert_eq!(record(&state, &id).await.status, JobStatus::Running);
    assert!(holds_slot(&state, &id));
    assert_eq!(stranded_count(&state).await, 1);
    state.jobs.stop_failing_job_record_writes();
    state
        .jobs
        .resume_and_recover(state.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    assert_eq!(
        wait_terminal(&state, &id).await.status,
        JobStatus::Succeeded
    );
    wait_unscheduled(&state).await;
    assert!(!holds_slot(&state, &id));
    assert!(
        state
            .jobs
            .recover_stranded(&state, "default", "default", true)
            .await
            .unwrap()
            .jobs
            .is_empty()
    );
    assert_eq!(stranded_count(&state).await, 0);
    assert_eq!(state.jobs.stranded_count("other"), 1);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn resumed_cancellation_from_disk_keeps_another_tenants_gauge() {
    let state = seeded().await;
    state.jobs.panic_worker_once();
    let id = run_with_faults(&state, "resume-cold", &[JobStatus::Failed], ALL_WRITES).await;
    wait_unscheduled(&state).await;
    state.jobs.stop_failing_job_record_writes();
    state
        .jobs
        .cancel("default", "default", &id, JobActor::request(None), None)
        .await
        .unwrap();
    state.jobs.shutdown().await;
    let cold = AppState::new_shared(state.jobs.raw_backend.clone());
    strand_cancel(&cold, "other").await;
    cold.jobs
        .recover_tenant(cold.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    assert_eq!(record(&cold, &id).await.status, JobStatus::Canceled);
    assert_active(&cold, 0, 0, 1);
    cold.jobs.shutdown().await;
}

fn assert_active(state: &AppState, queued: usize, running: usize, cancel_requested: usize) {
    let text = state.jobs.metrics_text();
    for (status, count) in [
        ("queued", queued),
        ("running", running),
        ("cancel_requested", cancel_requested),
    ] {
        assert!(
            text.contains(&format!(
                "cognigraph_jobs_active{{status=\"{status}\"}} {count}\n"
            )),
            "{status} should be {count}: {text}"
        );
    }
}

async fn strand_cancel(state: &AppState, tenant: &str) -> String {
    let jobs = &state.jobs;
    jobs.fail_job_record_writes(&[JobStatus::Failed], ALL_WRITES);
    jobs.panic_worker_once();
    let id = jobs
        .submit(
            state.clone(),
            tenant.into(),
            "old".into(),
            JobActor::request(None),
            tenant,
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    wait_unscheduled(state).await;
    jobs.stop_failing_job_record_writes();
    let result = jobs
        .cancel(tenant, "old", &id, JobActor::request(None), None)
        .await
        .unwrap();
    assert_eq!(result.job.status, JobStatus::CancelRequested);
    id
}

#[tokio::test]
async fn failed_cold_recovery_then_local_cancellation_has_no_slot_to_release() {
    let state = seeded().await;
    state.jobs.panic_worker_once();
    let id = run_with_faults(
        &state,
        "resume-cold-retry",
        &[JobStatus::Failed],
        ALL_WRITES,
    )
    .await;
    wait_unscheduled(&state).await;
    state.jobs.stop_failing_job_record_writes();
    state.jobs.shutdown().await;
    let cold = AppState::new_shared(state.jobs.raw_backend.clone());
    let jobs = &cold.jobs;
    strand_cancel(&cold, "other").await;
    jobs.fail_job_record_writes(&[JobStatus::Queued], ALL_WRITES);
    assert!(
        jobs.recover_tenant(cold.clone(), "default".into(), "default".into())
            .await
            .is_err()
    );
    jobs.stop_failing_job_record_writes();
    assert!(!holds_slot(&cold, &id));
    assert_active(&cold, 0, 0, 1);
    jobs.cancel("default", "default", &id, JobActor::request(None), None)
        .await
        .unwrap();
    assert_eq!(record(&cold, &id).await.status, JobStatus::CancelRequested);
    assert_active(&cold, 0, 0, 2);
    jobs.recover_tenant(cold.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    assert_eq!(record(&cold, &id).await.status, JobStatus::Canceled);
    assert_active(&cold, 0, 0, 1);
    jobs.recover_stranded(&cold, "other", "old", false)
        .await
        .unwrap();
    assert_active(&cold, 0, 0, 0);
    jobs.shutdown().await;
}

#[tokio::test]
async fn retirement_releases_only_this_tenants_cancellation() {
    let state = seeded().await;
    let jobs = &state.jobs;
    strand_cancel(&state, "first").await;
    strand_cancel(&state, "second").await;
    jobs.pause_tenant("first").await;
    for _ in 0..2 {
        jobs.retire_tenant("first");
        assert_active(&state, 0, 0, 1);
        assert_eq!(jobs.stranded_count("first"), 0);
        assert_eq!(jobs.stranded_count("second"), 1);
    }
    jobs.resume_tenant("first");
    jobs.pause_worker_claims();
    let replacement = jobs
        .submit(
            state.clone(),
            "first".into(),
            "new".into(),
            JobActor::request(None),
            "new-job",
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    wait_unscheduled(&state).await;
    assert_eq!(
        jobs.get("first", "new", &replacement).await.unwrap().status,
        JobStatus::Queued
    );
    assert_active(&state, 1, 0, 1);
    jobs.recover_stranded(&state, "second", "old", false)
        .await
        .unwrap();
    assert_active(&state, 1, 0, 0);
    jobs.cancel("first", "new", &replacement, JobActor::request(None), None)
        .await
        .unwrap();
    jobs.resume_worker_claims();
    assert_active(&state, 0, 0, 0);
    jobs.shutdown().await;
}

#[tokio::test]
async fn stranded_cancellation_and_another_tenants_dispatch_are_disjoint() {
    let state = seeded().await;
    let jobs = &state.jobs;
    strand_cancel(&state, "other").await;
    assert_active(&state, 0, 0, 1);
    jobs.hold_next_checkpoint();
    let id = jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "held",
            JobKind::ConstructIngest,
            ingest_input("Meridian supplies Compound X."),
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    jobs.wait_for_held_checkpoint().await;
    assert_eq!(record(&state, &id).await.status, JobStatus::Running);
    assert_active(&state, 0, 1, 1);
    jobs.recover_stranded(&state, "other", "old", false)
        .await
        .unwrap();
    assert_active(&state, 0, 1, 0);
    jobs.release_held_checkpoint();
    wait_unscheduled(&state).await;
    assert_active(&state, 0, 0, 0);
    jobs.shutdown().await;
}
