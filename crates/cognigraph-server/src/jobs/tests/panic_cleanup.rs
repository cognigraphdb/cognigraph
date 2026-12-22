//! Panic cleanup.

use super::*;

#[tokio::test]
async fn worker_panic_releases_all_runtime_state_and_capacity() {
    let state = seeded().await;
    state.jobs.configure_governance(1, 1, 86_400, 100);
    state.jobs.panic_worker_once();
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "panic-cleanup-r1",
            JobKind::ConstructEvaluate,
            eval_input("panic-cleanup"),
        )
        .await
        .unwrap();

    let failed = wait_terminal(&state, &submission.job.id).await;
    wait_unscheduled(&state).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(
        failed
            .error
            .as_ref()
            .and_then(|error| error["code"].as_str()),
        Some("execution_failed")
    );
    assert!(
        state
            .jobs
            .metrics_text()
            .contains("cognigraph_jobs_active{status=\"running\"} 0\n")
    );
    assert!(
        state
            .jobs
            .active_jobs
            .lock()
            .expect("active jobs lock")
            .executing
            .is_none()
    );
    {
        let scheduler = state.jobs.scheduler.lock().expect("job scheduler lock");
        assert!(scheduler.running.is_none());
    }
    assert!(
        !state
            .jobs
            .scheduled
            .lock()
            .expect("job schedule lock")
            .contains(&("default".into(), submission.job.id.clone()))
    );
    assert!(
        !state
            .jobs
            .active_jobs
            .lock()
            .expect("active jobs lock")
            .slots
            .contains(&(
                "default".into(),
                "default".into(),
                submission.job.id.clone(),
            ))
    );

    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        state.jobs.pause_tenant("default"),
    )
    .await
    .expect("pause must not hang after a worker panic");
    let recovered = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        state
            .jobs
            .recover_tenant(state.clone(), "default".into(), "default".into()),
    )
    .await
    .expect("recovery must not hang after a worker panic")
    .unwrap();
    assert_eq!(recovered, 0);

    state.jobs.resume_tenant("default");
    let replacement = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "panic-cleanup-r2",
            JobKind::ConstructEvaluate,
            eval_input("panic-cleanup"),
        )
        .await
        .expect("the failed job must release its only capacity slot");
    assert_eq!(
        wait_terminal(&state, &replacement.job.id).await.status,
        JobStatus::Succeeded
    );
    state.jobs.shutdown().await;
}
#[test]
fn promotion_eval_validation_requires_real_disjoint_denominators() {
    let valid: EvalSpec = serde_json::from_value(json!({
        "space_id": "pharma",
        "questions": [{
            "id": "q1",
            "expected_facts": ["A --REL--> B", "A --REL--> B"],
            "forbidden_facts": ["A --REL--> C"]
        }]
    }))
    .unwrap();
    assert_eq!(validate_promotion_eval_spec(&valid).unwrap(), (1, 1));

    for invalid in [
        json!({"space_id":"pharma", "questions":[]}),
        json!({"space_id":"pharma", "questions":[{"id":"q1", "expected_facts":["not a fact"], "forbidden_facts":["A --REL--> C"]}]}),
        json!({"space_id":"pharma", "questions":[{"id":"q1", "expected_facts":["A --REL--> B"], "forbidden_facts":[]}]}),
        json!({"space_id":"pharma", "questions":[{"id":"q1", "expected_facts":["A --REL--> B"], "forbidden_facts":["A --REL--> B"]}]}),
        json!({"space_id":"pharma", "questions":[{"id":"q1", "expected_facts":["A --REL--> B"], "forbidden_facts":["A --REL--> C"]}, {"id":"q1", "expected_facts":[], "forbidden_facts":[]}]}),
    ] {
        let spec: EvalSpec = serde_json::from_value(invalid).unwrap();
        assert!(matches!(
            validate_promotion_eval_spec(&spec),
            Err(CogniGraphError::ValidationError(_))
        ));
    }
}
#[test]
fn canonical_digest_ignores_object_key_order() {
    let left = serde_json::from_str::<Value>(r#"{"a":1,"b":{"x":2,"y":3}}"#).unwrap();
    let right = serde_json::from_str::<Value>(r#"{"b":{"y":3,"x":2},"a":1}"#).unwrap();
    assert_eq!(digest_json(&left).unwrap(), digest_json(&right).unwrap());
}

async fn run_elsewhere(state: &AppState) -> JobRecord {
    let (tenant, incarnation) = ("other".to_string(), "other".to_string());
    let submitted = state
        .jobs
        .submit(
            state.clone(),
            tenant,
            incarnation,
            JobActor::request(None),
            "healthy",
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        )
        .await
        .unwrap();
    for _ in 0..400 {
        let job = state.jobs.get("other", "other", &submitted.job.id).await;
        let job = job.unwrap();
        if job.status.terminal() {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("the other tenant's job did not run")
}

async fn panicking(state: &AppState, kind: JobKind, input: Value) -> String {
    let actor = JobActor::request(None);
    let (tenant, incarnation) = ("default".to_string(), "default".to_string());
    let submitted = state
        .jobs
        .submit(
            state.clone(),
            tenant,
            incarnation,
            actor,
            "panics",
            kind,
            input,
        )
        .await
        .unwrap();
    submitted.job.header.id
}

/// The reads of one tenant's job panic in the worker's step, in the record of
/// that failure and, for a paused tenant, in the requeue. Each is contained.
#[tokio::test]
async fn a_panic_that_repeats_in_the_cleanup_stops_only_its_own_job() {
    for (paused, unrelated) in [(false, false), (false, true), (true, false)] {
        let raw = Arc::new(crate::test_faults::FaultyBackend::default());
        seed_raw(&*raw).await;
        let state = AppState::new_shared(raw.clone());
        let jobs = &state.jobs;
        if unrelated {
            jobs.data_errors
                .lock()
                .unwrap()
                .insert("default".into(), "unrelated".into());
        }
        let id = if paused {
            // Between two steps: the requeue at the pause reads the job.
            jobs.set_batch_size(1);
            jobs.cleanup.arm();
            let chunk = |id: &str| json!({"id": id, "text": "Meridian supplies Compound X."});
            let input = json!({"space_type": "pharma", "chunks": [chunk("c1"), chunk("c2")]});
            let id = panicking(&state, JobKind::ConstructIngest, input).await;
            jobs.cleanup.wait().await;
            jobs.fence_tenant("default").await;
            raw.panic_gets(JOBS_COLLECTION, true);
            jobs.cleanup.release();
            id
        } else {
            jobs.claimed.arm();
            let id = panicking(&state, JobKind::ConstructEvaluate, eval_input("pharma")).await;
            jobs.claimed.wait().await;
            raw.panic_gets(JOBS_COLLECTION, true);
            jobs.claimed.release();
            id
        };
        let contained = async {
            while jobs.stranded_count("default") == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), contained)
            .await
            .expect("the job is counted as stranded");
        wait_unscheduled(&state).await;
        raw.panic_gets(JOBS_COLLECTION, false);
        let health = jobs.health().unwrap_err();
        assert!(
            health.contains("`default`") && health.contains(&id),
            "{health}"
        );
        if !paused {
            jobs.recover_stranded(&state, "default", "default", true)
                .await
                .unwrap();
            assert_eq!(jobs.health().unwrap_err(), health);
            assert_eq!(health.contains("unrelated"), unrelated);
            let jobs_report = jobs
                .recover_stranded(&state, "default", "default", false)
                .await
                .unwrap();
            assert_eq!(jobs_report.jobs.len(), 1);
            assert_eq!(jobs.stranded_count("default"), 0);
            if unrelated {
                let remaining = jobs.health().unwrap_err();
                assert!(remaining.contains("unrelated") && !remaining.contains(&id));
                jobs.data_errors.lock().unwrap().remove("default");
            }
            jobs.health().unwrap();
        }
        assert_eq!(run_elsewhere(&state).await.status, JobStatus::Succeeded);
        tokio::time::timeout(std::time::Duration::from_secs(5), jobs.shutdown())
            .await
            .expect("shutdown finishes");
    }
}
