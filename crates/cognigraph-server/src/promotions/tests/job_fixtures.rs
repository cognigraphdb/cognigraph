//! Job fixtures.

use super::*;

pub(super) async fn wait_terminal(state: &AppState, id: &str) -> JobRecord {
    // Artifact verification can exceed a few seconds in debug builds on CI.
    // Bound elapsed time, including repository reads, and retain useful failure state.
    let budget = std::time::Duration::from_secs(60);
    let mut last_observed = None;
    let result = tokio::time::timeout(budget, async {
        loop {
            let job = state
                .jobs
                .get(TENANT, INCARNATION, id)
                .await
                .expect("submitted job");
            if job.status.terminal() {
                return job;
            }
            last_observed = Some((job.status, job.attempt, job.progress.clone()));
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    result.unwrap_or_else(|_| {
        panic!(
            "evaluation job `{id}` did not reach a terminal state within {budget:?}; \
             last status, attempt and progress: {last_observed:?}"
        )
    })
}
pub(super) async fn submit_evaluation(
    state: &AppState,
    idempotency_key: &str,
    context: PromotionContext,
) -> String {
    let submission = state
        .jobs
        .submit(
            state.clone(),
            TENANT.into(),
            INCARNATION.into(),
            JobActor::request(None),
            idempotency_key,
            JobKind::ConstructEvaluate,
            json!({
                "space_type": SPACE,
                "eval": eval_spec(),
                "promotion_context": context,
            }),
        )
        .await
        .expect("submit promotion evaluation");
    assert!(!submission.replayed);
    let id = submission.job.header.id;
    let finished = wait_terminal(state, &id).await;
    assert_eq!(
        finished.status,
        JobStatus::Succeeded,
        "evaluation failed: {:?}",
        finished.error
    );
    id
}
pub(super) async fn submit_delayed_evaluation(
    state: &AppState,
    idempotency_key: &str,
    context: PromotionContext,
) -> String {
    // Complete a real evaluation beyond the former 500 x 5 ms polling allowance.
    state.jobs.set_artifact_consumption_delay_ms(4_000);
    let started = tokio::time::Instant::now();
    // An import that discovers this active evaluation must not interrupt
    // consumption, even if the scan spans a cancellation poll.
    use tower::ServiceExt;
    let (id, ()) = tokio::join!(submit_evaluation(state, idempotency_key, context), async {
        state.jobs.wait_for_artifact_consumption_started().await;
        state.jobs.idle_scan.arm();
        let request = axum::http::Request::post("/import")
            .header("content-type", "application/json")
            .extension(User {
                username: "admin".into(),
                role: Role::Admin,
                tenant: TENANT.into(),
                key: "admin".into(),
            })
            .body(axum::body::Body::from(r#"{"collections":{}}"#))
            .unwrap();
        let (response, ()) = tokio::join!(
            crate::routes::admin::router()
                .with_state(state.clone())
                .oneshot(request),
            async {
                state.jobs.idle_scan.wait().await;
                tokio::time::sleep(Duration::from_millis(1200)).await;
                state.jobs.idle_scan.release();
            }
        );
        assert_eq!(response.unwrap().status(), axum::http::StatusCode::CONFLICT);
    });
    let job = wait_terminal(state, &id).await;
    assert_eq!(job.attempt, 1);
    assert!(!job.events.iter().any(|e| e.event == "interrupted"));
    assert!(started.elapsed() >= Duration::from_secs(4));
    state.jobs.set_artifact_consumption_delay_ms(0);
    id
}

pub(super) fn governed_context(
    candidate: &str,
    binding: &PolicyGovernanceBinding,
) -> PromotionContext {
    let mut context = promotion_context(candidate, &eval_spec());
    context.schema_version = M19_PROMOTION_CONTEXT_SCHEMA_VERSION;
    context.governance = Some(binding.clone());
    context
}

/// Check the missing-body refusal before testing a complete, conflicting job.
pub(super) async fn restore_collision_body(
    state: &AppState,
    raw: &dyn GraphBackend,
    snapshot: &Value,
    id: &str,
) {
    // A header alone cannot establish whether the two complete records
    // conflict. Import must leave even a supplied replacement body untouched.
    let bodies = crate::jobs::JOB_BODIES_COLLECTION;
    let result = state
        .promotions
        .import_snapshot(TENANT, INCARNATION, snapshot.clone())
        .await;
    assert!(
        matches!(result, Err(CogniGraphError::UnreadableRecord(message))
        if message.contains(&format!("{bodies}/{id}")))
    );
    assert!(
        raw.get_document("collision_snapshot_should_not_apply", "marker")
            .await
            .unwrap()
            .is_none()
    );
    assert!(raw.get_document(bodies, id).await.unwrap().is_none());

    // Restore only the matching detached body. The original conflict over
    // finished_at_ms must still be detected before the marker is written.
    raw.ensure_collection(bodies, CollectionType::Document)
        .await
        .unwrap();
    let body = snapshot["collections"][bodies]["documents"][id].clone();
    raw.create_document(bodies, body).await.unwrap();
}
