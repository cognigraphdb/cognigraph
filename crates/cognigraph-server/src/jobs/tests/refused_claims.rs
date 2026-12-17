//! A store that refuses the claim of a queued job, and then the record of
//! that failure, leaves the job `Queued`. The dispatcher keeps it and tries
//! again after a delay; a `Queued` job nothing holds is scheduled by operator
//! recovery.
use super::*;
use crate::jobs::stranded::StrandedJob;
use crate::test_faults::FaultyBackend;

async fn submit(state: &AppState, key: &str) -> String {
    let kind = JobKind::ConstructEvaluate;
    submit_kind(state, key, kind, eval_input("pharma")).await
}

async fn submit_kind(state: &AppState, key: &str, kind: JobKind, input: Value) -> String {
    let actor = JobActor::request(None);
    let (tenant, incarnation) = ("default".to_string(), "default".to_string());
    let submitted = state
        .jobs
        .submit(state.clone(), tenant, incarnation, actor, key, kind, input)
        .await
        .unwrap();
    submitted.job.header.id
}

/// Like `wait_unscheduled`, for work that has retry delays to wait out.
async fn drained(state: &AppState) {
    for _ in 0..1_000 {
        if state.jobs.scheduled.lock().unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("job stayed scheduled")
}

async fn attempts(state: &AppState, count: usize) {
    for _ in 0..1_000 {
        if state.jobs.failure_write_attempts() >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("the failure was not recorded {count} times")
}

async fn status(state: &AppState, id: &str) -> JobStatus {
    let job = state.jobs.get("default", "default", id).await.unwrap();
    job.status
}

async fn recover(state: &AppState, dry_run: bool) -> Vec<StrandedJob> {
    let report = state
        .jobs
        .recover_stranded(state, "default", "default", dry_run)
        .await;
    report.unwrap().jobs
}

#[tokio::test]
async fn refused_claims_wait_and_run_once_the_store_accepts_writes() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.fail_job_record_writes(&[JobStatus::Running, JobStatus::Failed], usize::MAX);
    let mut ids = Vec::new();
    for n in 0..3 {
        ids.push(submit(&state, &format!("refused-{n}")).await);
    }
    let started = tokio::time::Instant::now();
    attempts(&state, 6).await;
    // Two steps, each with its failure writes, and a delay between them.
    assert!(started.elapsed() >= std::time::Duration::from_millis(900));
    assert_eq!(jobs.scheduled.lock().unwrap().len(), 3);
    assert!(jobs.metrics.dispatches.load(Ordering::Relaxed) <= 3);
    for id in &ids {
        assert_eq!(status(&state, id).await, JobStatus::Queued);
    }
    // The queue still holds them, so recovery has nothing to do.
    assert_eq!(jobs.stranded_count("default"), 0);
    assert!(recover(&state, false).await.is_empty());

    jobs.stop_failing_job_record_writes();
    drained(&state).await;
    for id in &ids {
        let done = jobs.get("default", "default", id).await.unwrap();
        assert_eq!((done.status, done.attempt), (JobStatus::Succeeded, 1));
    }
    assert!(jobs.active_jobs.lock().unwrap().slots.is_empty());
    jobs.shutdown().await;
}

#[tokio::test]
async fn one_refused_job_lets_the_tenants_other_jobs_run() {
    let state = seeded().await;
    let jobs = &state.jobs;
    // Refuses the first job's claim and all three records of its failure.
    jobs.fail_job_record_writes(&[JobStatus::Running, JobStatus::Failed], 4);
    let first = submit(&state, "refused").await;
    let second = submit(&state, "behind-it").await;
    drained(&state).await;
    let first = jobs.get("default", "default", &first).await.unwrap();
    let second = jobs.get("default", "default", &second).await.unwrap();
    assert_eq!(first.status, JobStatus::Succeeded);
    assert_eq!(second.status, JobStatus::Succeeded);
    // The refused job went behind the other one.
    assert!(second.finished_at_ms.unwrap() <= first.started_at_ms.unwrap());
    jobs.shutdown().await;
}

#[tokio::test]
async fn a_begun_job_whose_failure_is_refused_is_stranded_and_not_repeated() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.set_batch_size(1);
    jobs.cleanup.arm();
    let chunk = |id: &str| json!({"id": id, "text": "Meridian supplies Compound X."});
    let input = json!({"space_type": "pharma", "chunks": [chunk("c1"), chunk("c2")]});
    let id = submit_kind(&state, "second-step", JobKind::ConstructIngest, input).await;
    jobs.cleanup.wait().await;
    // The second step finds the job claimed by the first.
    let every = [JobStatus::Running, JobStatus::Succeeded, JobStatus::Failed];
    jobs.fail_job_record_writes(&every, usize::MAX);
    jobs.cleanup.release();
    drained(&state).await;
    assert_eq!(status(&state, &id).await, JobStatus::Running);
    assert_eq!(jobs.stranded_count("default"), 1);
    assert_eq!(jobs.failure_write_attempts(), 3);
    jobs.stop_failing_job_record_writes();
    jobs.shutdown().await;
}

async fn faulty() -> (Arc<FaultyBackend>, AppState) {
    let raw = Arc::new(FaultyBackend::new(NativeBackend::new()));
    seed_raw(&*raw).await;
    (raw.clone(), AppState::new_shared(raw))
}

#[tokio::test]
async fn a_job_that_cannot_be_read_yet_is_tried_again() {
    let (raw, state) = faulty().await;
    state.jobs.cleanup.arm();
    submit(&state, "before").await;
    state.jobs.cleanup.wait().await;
    let id = submit(&state, "unread").await;
    raw.fail_gets(JOBS_COLLECTION);
    state.jobs.cleanup.release();
    attempts(&state, 3).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(state.jobs.scheduled.lock().unwrap().len(), 1);
    raw.restore_gets(JOBS_COLLECTION);
    drained(&state).await;
    assert_eq!(status(&state, &id).await, JobStatus::Succeeded);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_record_that_does_not_parse_is_stranded_and_not_tried_again() {
    let (raw, state) = faulty().await;
    state.jobs.cleanup.arm();
    submit(&state, "before").await;
    state.jobs.cleanup.wait().await;
    let id = submit(&state, "damaged").await;
    let damage = json!({"attempt": "not a number"});
    raw.inner
        .update_document(JOBS_COLLECTION, &id, damage)
        .await
        .unwrap();
    state.jobs.cleanup.release();
    drained(&state).await;
    assert_eq!(state.jobs.stranded_count("default"), 1);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn recovery_schedules_a_queued_job_nothing_holds() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.pause_worker_claims();
    let id = submit(&state, "orphan").await;
    wait_unscheduled(&state).await;
    jobs.remember_stranded("default", &id, Some("the store refused".into()));
    jobs.resume_worker_claims();

    let preview = recover(&state, true).await;
    assert_eq!(preview.len(), 1);
    assert_eq!(
        (preview[0].from, preview[0].to),
        (JobStatus::Queued, JobStatus::Queued)
    );
    assert!(jobs.scheduled.lock().unwrap().is_empty());
    assert_eq!(jobs.stranded_count("default"), 1);

    assert_eq!(recover(&state, false).await.len(), 1);
    assert_eq!(jobs.stranded_count("default"), 0);
    wait_unscheduled(&state).await;
    let done = jobs.get("default", "default", &id).await.unwrap();
    assert_eq!((done.status, done.attempt), (JobStatus::Succeeded, 1));
    assert_eq!(done.recoveries, 0);
    assert!(recover(&state, true).await.is_empty());
    jobs.shutdown().await;
}

#[tokio::test]
async fn recovery_leaves_the_queue_of_a_paused_tenant_to_its_activation() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.pause_worker_claims();
    let id = submit(&state, "suspended").await;
    wait_unscheduled(&state).await;
    jobs.resume_worker_claims();
    jobs.remember_stranded("default", &id, None);
    jobs.pause_tenant("default").await;
    assert!(recover(&state, false).await.is_empty());
    assert_eq!(jobs.stranded_count("default"), 1, "nothing scheduled it");
    jobs.resume_and_recover(state.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    assert_eq!(jobs.stranded_count("default"), 0);
    wait_unscheduled(&state).await;
    assert_eq!(status(&state, &id).await, JobStatus::Succeeded);
    jobs.shutdown().await;
}

#[tokio::test]
async fn a_requeue_at_a_pause_that_cannot_read_the_job_is_counted() {
    let (raw, state) = faulty().await;
    let jobs = &state.jobs;
    jobs.set_batch_size(1);
    jobs.cleanup.arm();
    let chunk = |id: &str| json!({"id": id, "text": "Meridian supplies Compound X."});
    let input = json!({"space_type": "pharma", "chunks": [chunk("c1"), chunk("c2")]});
    let id = submit_kind(&state, "two-batches", JobKind::ConstructIngest, input).await;
    jobs.cleanup.wait().await;
    jobs.fence_tenant("default").await;
    raw.fail_gets(JOBS_COLLECTION);
    jobs.cleanup.release();
    wait_unscheduled(&state).await;
    raw.restore_gets(JOBS_COLLECTION);
    assert_eq!(status(&state, &id).await, JobStatus::Running);
    assert_eq!(jobs.stranded_count("default"), 1);
    jobs.resume_and_recover(state.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    wait_unscheduled(&state).await;
    assert_eq!(status(&state, &id).await, JobStatus::Succeeded);
    assert_eq!(jobs.stranded_count("default"), 0);
    jobs.shutdown().await;
}

#[tokio::test]
async fn failure_writes_stop_at_a_new_retry() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.fail_job_record_writes(&[JobStatus::Running, JobStatus::Failed], 3);
    let id = submit(&state, "raced").await;
    attempts(&state, 2).await;
    let actor = || JobActor::request(None);
    let cancel = jobs
        .cancel("default", "default", &id, actor(), None)
        .await
        .unwrap();
    let retry = || {
        jobs.retry(
            state.clone(),
            "default",
            "default",
            &id,
            actor(),
            "fresh",
            RetryMode::Restart,
            None,
        )
    };
    let res = retry().await.unwrap();
    drained(&state).await;
    let replay = retry().await.unwrap();
    assert_eq!(cancel.job.status, JobStatus::Canceled);
    assert_eq!(res.job.status, JobStatus::Queued);
    assert!(replay.replayed);
    assert_eq!(replay.job.attempt, 1);
    assert!(jobs.active_jobs.lock().unwrap().slots.is_empty());
    jobs.shutdown().await;
    assert_eq!(replay.job.status, JobStatus::Succeeded);
}
#[tokio::test]
async fn canceling_the_front_preserves_the_tenant_delay() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.fail_job_record_writes(&[JobStatus::Running, JobStatus::Failed], 4);
    let a = submit(&state, "refused").await;
    let b = submit(&state, "later").await;
    let deadline = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting = {
                let scheduler = jobs.scheduler.lock().unwrap();
                scheduler
                    .by_tenant
                    .get("default")
                    .and_then(|queue| queue.front())
                    .filter(|work| work.id == b)
                    .and_then(|work| work.retry_at)
            };
            if let Some(deadline) = waiting {
                break deadline;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    jobs.cancel("default", "default", &b, JobActor::request(None), None)
        .await
        .unwrap();
    assert_eq!(
        jobs.scheduler.lock().unwrap().by_tenant["default"]
            .front()
            .unwrap()
            .retry_at,
        Some(deadline)
    );
    drained(&state).await;
    assert!(tokio::time::Instant::now() >= deadline);
    assert_eq!(status(&state, &a).await, JobStatus::Succeeded);
    jobs.shutdown().await
}

#[tokio::test]
async fn canceling_a_stranded_queued_job_restores_health() {
    let (raw, state) = faulty().await;
    state.jobs.cleanup.arm();
    submit(&state, "before").await;
    state.jobs.cleanup.wait().await;
    let id = submit(&state, "panic-before-claim").await;
    raw.panic_gets(JOBS_COLLECTION, true);
    state.jobs.cleanup.release();
    drained(&state).await;
    raw.panic_gets(JOBS_COLLECTION, false);
    assert!(state.jobs.health().unwrap_err().contains(&id));
    state
        .jobs
        .cancel("default", "default", &id, JobActor::request(None), None)
        .await
        .unwrap();
    assert_eq!(state.jobs.stranded_count("default"), 0);
    state.jobs.health().unwrap();
    state.jobs.shutdown().await;
}
