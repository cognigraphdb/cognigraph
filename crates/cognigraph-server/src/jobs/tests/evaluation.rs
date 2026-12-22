//! Evaluation.

use super::*;

#[tokio::test]
async fn m21_evaluation_input_closes_nested_eval_fields_without_breaking_legacy() {
    let state = seeded().await;
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/m18/promotion-evaluation.json"
    ))
    .unwrap();

    for pointer in ["/eval", "/eval/questions/0"] {
        let mut legacy = fixture["input"].clone();
        legacy
            .pointer_mut(pointer)
            .and_then(Value::as_object_mut)
            .unwrap()
            .insert(
                "unverified_semantics".into(),
                json!("ignored by the legacy diagnostic contract"),
            );
        prepare_payload(&state, JobKind::ConstructEvaluate, &legacy, 1)
            .await
            .expect("pre-M21 evaluation inputs retain their historical permissive shape");

        let mut m21 = legacy;
        m21["promotion_context"]["schema_version"] =
            json!(crate::promotions::M21_PROMOTION_CONTEXT_SCHEMA_VERSION);
        let error = prepare_payload(&state, JobKind::ConstructEvaluate, &m21, 1)
            .await
            .expect_err("M21 evaluation input must reject unknown nested EvalSpec fields");
        assert!(
            matches!(error, CogniGraphError::ValidationError(ref message) if message.contains("unknown field `unverified_semantics`")),
            "unexpected M21 strict-wire error: {error}"
        );
    }
    state.jobs.shutdown().await;
}
#[tokio::test]
async fn promotion_source_recomputes_and_latches_tampered_job_input_digest() {
    let raw = Arc::new(NativeBackend::new());
    seed_raw(&*raw).await;
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    let state = AppState::new_shared(raw.clone());
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/m18/promotion-evaluation.json"
    ))
    .unwrap();
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "m18-input-digest-corruption",
            JobKind::ConstructEvaluate,
            fixture["input"].clone(),
        )
        .await
        .unwrap();
    let job = wait_terminal(&state, &submission.job.id).await;
    assert_eq!(job.status, JobStatus::Succeeded);

    let mut stored = raw
        .get_document(JOBS_COLLECTION, &job.id)
        .await
        .unwrap()
        .unwrap();
    stored["input_digest"] = json!("0".repeat(64));
    raw.replace_document(JOBS_COLLECTION, &job.id, stored)
        .await
        .unwrap();

    assert!(matches!(
        state
            .jobs
            .promotion_evaluation_source("default", "default", &job.id)
            .await,
        Err(CogniGraphError::DocumentConflict(message))
            if message.contains(&job.id) && message.contains("input digest mismatch")
    ));
    assert!(state.jobs.health().is_err());
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn detached_evaluation_accepts_legacy_promotion_and_diagnostic_bodies() {
    let source = seeded().await;
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/m18/promotion-evaluation.json"
    ))
    .unwrap();
    let mut diagnostic = fixture["input"].clone();
    diagnostic
        .as_object_mut()
        .unwrap()
        .remove("promotion_context");
    diagnostic["eval"]["questions"] = json!([]);
    for input in [fixture["input"].clone(), diagnostic] {
        let payload = prepare_payload(&source, JobKind::ConstructEvaluate, &input, 1)
            .await
            .unwrap();
        let body = json!({"_execution": payload, "input": input});
        let target = AppState::new_shared(Arc::new(NativeBackend::new()));
        target
            .promotions
            .import_snapshot(
                "default",
                "default",
                json!({"collections": {(JOB_BODIES_COLLECTION): {
                    "type":"document", "documents":{"legacy":body}
                }}}),
            )
            .await
            .unwrap();
        target.jobs.shutdown().await;
    }
    source.jobs.shutdown().await;
}

#[tokio::test]
async fn an_evaluation_never_writes_side_views_or_grounded_facts() {
    let state = seeded().await;
    let jobs = &state.jobs;
    let id = jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "eval-progress",
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        )
        .await
        .unwrap()
        .job
        .id
        .clone();
    for field in ["side_views_written", "facts_grounded"] {
        let mut job = wait_terminal(&state, &id).await;
        assert_eq!(job.status, JobStatus::Succeeded);
        job.validate_replayed_success().unwrap();
        if field == "facts_grounded" {
            job.progress.facts_grounded = 1
        } else {
            job.progress.side_views_written = 1
        };
        let refusal = job.validate_replayed_success().unwrap_err();
        assert!(refusal.to_string().contains(field), "{refusal}");
        // Historical terminal results do not strand unrelated work on startup.
        jobs.validate_recoverable_job("default", "default", &job)
            .unwrap();
        job.status = JobStatus::Queued;
        let refusal = jobs.validate_stored_work(&job).unwrap_err();
        assert!(refusal.to_string().contains(field), "{refusal}");
        job.kind = if field == "facts_grounded" {
            JobKind::ConstructIngest
        } else {
            JobKind::SideviewsGenerate
        };
        assert!(
            jobs.validate_stored_work(&job)
                .unwrap_err()
                .to_string()
                .contains(field)
        );
    }
    jobs.shutdown().await;
}
