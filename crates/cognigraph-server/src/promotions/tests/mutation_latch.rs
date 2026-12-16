//! The promotion mutation latch: set only by a stored record that fails
//! validation or by a committed decision whose head could not be written,
//! and cleared by the step its error names.

use super::*;

pub(super) struct Fixture {
    pub(super) state: AppState,
    pub(super) raw: Arc<dyn GraphBackend>,
    pub(super) manager: Arc<PromotionManager>,
    pub(super) faults: Arc<StoreFaults>,
    pub(super) evidence_id: String,
    pub(super) candidate_job_id: String,
    pub(super) target: PromotionTarget,
}

/// A tenant with one registered, gate-passing evidence bundle and no
/// promotion yet.
pub(super) async fn fixture() -> Fixture {
    let faults = Arc::new(StoreFaults::default());
    let raw: Arc<dyn GraphBackend> = Arc::new(FailNextBatchBackend {
        inner: Arc::new(NativeBackend::new()),
        fail_next_batch: Arc::new(AtomicBool::new(false)),
        faults: faults.clone(),
    });
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    raw.create_edge(
        "facts",
        json!({
            "_key": "latch-expected-fact",
            "_from": "entities/meridian",
            "_to": "entities/compound-x",
            "relation_type": "SUPPLIES",
            "space_id": SPACE,
            "evidence_chunk_id": "latch-chunk-1",
        }),
    )
    .await
    .unwrap();
    let state = AppState::new_shared(raw.clone());
    let manager = state.promotions.clone();
    let baseline = promotion_context("baseline-0", &eval_spec());
    let candidate = promotion_context("candidate-a", &eval_spec());
    let candidate_job_id = submit_evaluation(&state, "latch-cand-1", candidate.clone()).await;
    let request = RegisterEvidenceRequest {
        baseline_original_job_id: submit_evaluation(&state, "latch-base-1", baseline.clone()).await,
        baseline_replay_job_id: submit_evaluation(&state, "latch-base-2", baseline).await,
        candidate_original_job_id: candidate_job_id.clone(),
        candidate_replay_job_id: submit_evaluation(&state, "latch-cand-2", candidate).await,
        expected_head_decision_id: None,
    };
    let evidence = manager
        .register_evidence(TENANT, INCARNATION, admin(), "latch-evidence", request)
        .await
        .unwrap();
    Fixture {
        state,
        raw,
        manager,
        faults,
        evidence_id: evidence.record.id,
        candidate_job_id,
        target: PromotionTarget {
            space_type: SPACE.into(),
            channel: "stable".into(),
        },
    }
}

pub(super) async fn promote(
    fixture: &Fixture,
    key: &str,
) -> Result<PromotionMutation<PromotionDecision>, CogniGraphError> {
    fixture
        .manager
        .promote(
            TENANT,
            INCARNATION,
            &fixture.evidence_id,
            admin(),
            key,
            PromoteRequest {
                expected_head_decision_id: None,
                reason: "candidate A passed the frozen gates".into(),
            },
        )
        .await
}

/// Ingest admission and a governance mutation both pass.
pub(super) async fn assert_mutations_accepted(fixture: &Fixture, key: &str) {
    fixture.manager.health().unwrap();
    {
        let _guard = fixture.manager.transition_lock.lock(TENANT).await;
        fixture
            .manager
            .ensure_unmaterialized_ingest_allowed_locked(TENANT, INCARNATION, SPACE)
            .await
            .unwrap();
    }
    fixture
        .manager
        .decide(
            TENANT,
            INCARNATION,
            &fixture.evidence_id,
            admin(),
            key,
            PromotionAction::Reject,
            "audit-only rejection after the latch cleared".into(),
            None,
            None,
            None,
        )
        .await
        .unwrap();
}

pub(super) fn assert_fenced(fixture: &Fixture) {
    assert!(matches!(
        fixture.manager.ensure_mutations_healthy(TENANT),
        Err(CogniGraphError::ConnectionError(_))
    ));
}

#[test]
fn a_failed_evidence_read_on_current_is_returned_without_fencing_mutations() {
    lifecycle(|| async {
        let fixture = fixture().await;
        promote(&fixture, "latch-promote").await.unwrap();

        fixture.faults.fail_next_read(EVIDENCE_COLLECTION);
        let read = fixture
            .manager
            .current(TENANT, INCARNATION, &fixture.target)
            .await;
        assert!(
            matches!(&read, Err(CogniGraphError::BackendError(message)) if message.contains("injected store read failure")),
            "{read:?}"
        );

        let head = fixture
            .manager
            .current(TENANT, INCARNATION, &fixture.target)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(head.selection.evidence_id, fixture.evidence_id);
        assert_mutations_accepted(&fixture, "latch-reject-after-read").await;
        fixture.state.jobs.shutdown().await;
    });
}

#[test]
fn a_failed_job_read_while_checking_evidence_provenance_does_not_fence() {
    lifecycle(|| async {
        let fixture = fixture().await;
        promote(&fixture, "latch-promote").await.unwrap();

        fixture.faults.fail_next_read(JOB_ARCHIVE_COLLECTION);
        assert!(matches!(
            fixture
                .manager
                .current(TENANT, INCARNATION, &fixture.target)
                .await,
            Err(CogniGraphError::BackendError(_))
        ));
        assert_mutations_accepted(&fixture, "latch-reject-after-job-read").await;
        fixture.state.jobs.shutdown().await;
    });
}

#[test]
fn a_stored_job_whose_input_digest_does_not_match_still_fences() {
    lifecycle(|| async {
        let fixture = fixture().await;
        promote(&fixture, "latch-promote").await.unwrap();

        let mut stored = fixture
            .raw
            .get_document(JOBS_COLLECTION, &fixture.candidate_job_id)
            .await
            .unwrap()
            .unwrap();
        stored["input_digest"] = json!("0".repeat(64));
        fixture
            .raw
            .replace_document(JOBS_COLLECTION, &fixture.candidate_job_id, stored)
            .await
            .unwrap();

        assert!(
            fixture
                .manager
                .current(TENANT, INCARNATION, &fixture.target)
                .await
                .is_err()
        );
        assert_fenced(&fixture);
        fixture.state.jobs.shutdown().await;
    });
}

#[test]
fn a_stored_evidence_record_that_fails_validation_still_fences_mutations() {
    lifecycle(|| async {
        let fixture = fixture().await;
        promote(&fixture, "latch-promote").await.unwrap();

        let key = scoped_key(TENANT, INCARNATION, "e", &fixture.evidence_id);
        let raw = fixture.raw.clone();
        let mut stored = raw
            .get_document(EVIDENCE_COLLECTION, &key)
            .await
            .unwrap()
            .unwrap();
        stored["evidence_digest"] = json!(digest("tampered-evidence"));
        raw.replace_document(EVIDENCE_COLLECTION, &key, stored)
            .await
            .unwrap();

        assert!(
            fixture
                .manager
                .current(TENANT, INCARNATION, &fixture.target)
                .await
                .is_err()
        );
        assert_fenced(&fixture);
        fixture.state.jobs.shutdown().await;
    });
}

#[test]
fn a_failed_head_write_after_a_committed_promotion_is_cleared_by_replaying_the_request() {
    lifecycle(|| async {
        let fixture = fixture().await;
        fixture.faults.fail_next_write(HEADS_COLLECTION);
        let error = promote(&fixture, "latch-promote").await.unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("committed but its head projection failed"),
            "{message}"
        );
        assert!(
            message.contains("replay the same idempotent request"),
            "{message}"
        );
        assert!(
            message.contains("POST /api/admin/promotions/recover"),
            "{message}"
        );
        assert_fenced(&fixture);

        let replay = promote(&fixture, "latch-promote").await.unwrap();
        assert!(replay.replayed);
        assert!(replay.head_changed);
        assert_mutations_accepted(&fixture, "latch-reject-after-replay").await;
        fixture.state.jobs.shutdown().await;
    });
}

#[test]
fn a_failed_head_write_is_cleared_by_reconciling_the_target_but_not_by_a_dry_run() {
    lifecycle(|| async {
        let fixture = fixture().await;
        fixture.faults.fail_next_write(HEADS_COLLECTION);
        promote(&fixture, "latch-promote").await.unwrap_err();
        assert_fenced(&fixture);

        let preview = fixture
            .manager
            .reconcile(TENANT, INCARNATION, &fixture.target, true)
            .await
            .unwrap();
        assert!(preview.head_changed);
        assert_fenced(&fixture);

        let applied = fixture
            .manager
            .reconcile(TENANT, INCARNATION, &fixture.target, false)
            .await
            .unwrap();
        assert!(applied.head_changed);
        assert_mutations_accepted(&fixture, "latch-reject-after-reconcile").await;
        fixture.state.jobs.shutdown().await;
    });
}

#[test]
fn reconciling_the_target_keeps_the_fence_when_a_later_failure_replaced_the_head_write() {
    lifecycle(|| async {
        let fixture = fixture().await;
        fixture.faults.fail_next_write(HEADS_COLLECTION);
        promote(&fixture, "latch-promote").await.unwrap_err();
        fixture
            .manager
            .record_error(TENANT, "a stored record failed validation".into());

        fixture
            .manager
            .reconcile(TENANT, INCARNATION, &fixture.target, false)
            .await
            .unwrap();
        assert_fenced(&fixture);
        fixture.state.jobs.shutdown().await;
    });
}

#[test]
fn a_missing_evaluation_body_fences_promotion_mutations() {
    lifecycle(|| async {
        let f = fixture().await;
        f.raw
            .delete_document(crate::jobs::JOB_BODIES_COLLECTION, &f.candidate_job_id)
            .await
            .unwrap();
        let result = f
            .manager
            .authoritative_evaluation_source(TENANT, INCARNATION, &f.candidate_job_id)
            .await;
        assert!(matches!(result, Err(CogniGraphError::UnreadableRecord(_))));
        assert_fenced(&f);
        f.state.jobs.shutdown().await;
    });
}
