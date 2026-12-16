//! The promotion mutation latch: set only by a stored record that fails
//! validation or by a committed decision whose head could not be written,
//! and cleared by the step its error names.

use super::*;

struct Fixture {
    state: AppState,
    raw: Arc<dyn GraphBackend>,
    manager: Arc<PromotionManager>,
    faults: Arc<StoreFaults>,
    evidence_id: String,
    candidate_job_id: String,
    target: PromotionTarget,
}

/// A tenant with one registered, gate-passing evidence bundle and no
/// promotion yet.
async fn fixture() -> Fixture {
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

async fn promote(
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
async fn assert_mutations_accepted(fixture: &Fixture, key: &str) {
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

fn assert_fenced(fixture: &Fixture) {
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

/// How the stored candidate job of the evidence is damaged.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Damage {
    /// An archive copy without its archive mark: it parses and fails its check.
    UnmarkedArchive,
    MissingBody,
    UnreadableBody,
    InputDigest,
    /// Sound by itself, but not the run the evidence was registered from.
    OtherAttempt,
}

type Rows = Vec<(&'static str, Option<Value>)>;

async fn candidate_rows(f: &Fixture) -> Rows {
    let mut rows = Vec::new();
    for collection in [
        JOBS_COLLECTION,
        JOB_ARCHIVE_COLLECTION,
        crate::jobs::JOB_BODIES_COLLECTION,
    ] {
        let row = f.raw.get_document(collection, &f.candidate_job_id).await;
        rows.push((collection, row.unwrap()));
    }
    rows
}

async fn put_candidate_rows(f: &Fixture, rows: Rows) {
    for (collection, row) in rows {
        let id = &f.candidate_job_id;
        if f.raw.get_document(collection, id).await.unwrap().is_some() {
            f.raw.delete_document(collection, id).await.unwrap();
        }
        if let Some(row) = row {
            f.raw.create_document(collection, row).await.unwrap();
        }
    }
}

/// Damage the candidate job and return its rows as they were.
async fn damage_candidate(f: &Fixture, damage: Damage) -> Rows {
    let sound = candidate_rows(f).await;
    let mut rows = sound.clone();
    match damage {
        Damage::UnmarkedArchive => rows[1].1 = rows[0].1.take(),
        Damage::MissingBody => rows[2].1 = None,
        Damage::UnreadableBody => {
            rows[2].1.as_mut().unwrap()["_execution"] = json!("garbage");
        }
        Damage::InputDigest => {
            rows[0].1.as_mut().unwrap()["input_digest"] = json!("0".repeat(64));
        }
        Damage::OtherAttempt => rows[0].1.as_mut().unwrap()["attempt"] = json!(7),
    }
    put_candidate_rows(f, rows).await;
    sound
}

async fn register_over(
    f: &Fixture,
    candidate: &str,
    key: &str,
) -> Result<PromotionMutation<PromotionEvidence>, CogniGraphError> {
    f.manager
        .register_evidence(
            TENANT,
            INCARNATION,
            admin(),
            key,
            RegisterEvidenceRequest {
                candidate_original_job_id: candidate.into(),
                candidate_replay_job_id: "a".repeat(64),
                baseline_original_job_id: "b".repeat(64),
                baseline_replay_job_id: "c".repeat(64),
                expected_head_decision_id: None,
            },
        )
        .await
}

async fn stored_decisions(f: &Fixture) -> usize {
    f.raw
        .list_documents(DECISIONS_COLLECTION, None, None)
        .await
        .unwrap()
        .len()
}

#[test]
fn registering_evidence_over_a_damaged_job_fences() {
    for damage in [
        Damage::UnmarkedArchive,
        Damage::MissingBody,
        Damage::UnreadableBody,
        Damage::InputDigest,
    ] {
        lifecycle(move || async move {
            let f = fixture().await;
            damage_candidate(&f, damage).await;
            let refused = register_over(&f, &f.candidate_job_id, "latch-damaged").await;
            let error = refused.map(|_| ()).unwrap_err();
            // A malformed archive record stays the conflict recovery reports.
            assert_eq!(
                matches!(error, CogniGraphError::DocumentConflict(_)),
                damage == Damage::UnmarkedArchive,
                "{damage:?}: {error:?}"
            );
            assert_fenced(&f);
            f.state.jobs.shutdown().await;
        });
    }
}

#[test]
fn registering_evidence_over_the_wrong_job_or_a_failed_read_does_not_fence() {
    lifecycle(|| async {
        let f = fixture().await;
        let unknown = register_over(&f, &"d".repeat(64), "latch-unknown").await;
        assert!(matches!(
            unknown,
            Err(CogniGraphError::DocumentNotFound { .. })
        ));
        // A sound job that is no evaluation to promote: the caller's mistake.
        let sound = candidate_rows(&f).await;
        let mut failed = sound.clone();
        failed[0].1.as_mut().unwrap()["status"] = json!("failed");
        put_candidate_rows(&f, failed).await;
        let wrong = register_over(&f, &f.candidate_job_id, "latch-failed").await;
        assert!(matches!(wrong, Err(CogniGraphError::DocumentConflict(_))));
        put_candidate_rows(&f, sound).await;
        f.faults.fail_next_read(JOB_ARCHIVE_COLLECTION);
        let unread = register_over(&f, &f.candidate_job_id, "latch-unread").await;
        assert!(matches!(unread, Err(CogniGraphError::BackendError(_))));
        assert_mutations_accepted(&f, "latch-reject-after-mistakes").await;
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn a_decision_over_a_damaged_source_job_is_refused_before_it_is_stored() {
    for damage in [
        Damage::UnmarkedArchive,
        Damage::MissingBody,
        Damage::UnreadableBody,
        Damage::InputDigest,
        Damage::OtherAttempt,
    ] {
        for action in [PromotionAction::Promote, PromotionAction::Reject] {
            lifecycle(move || async move {
                let f = fixture().await;
                let sound = damage_candidate(&f, damage).await;
                let decide = || {
                    f.manager.decide(
                        TENANT,
                        INCARNATION,
                        &f.evidence_id,
                        admin(),
                        "latch-first",
                        action,
                        "a decision on the registered bundle".into(),
                        None,
                        None,
                        None,
                    )
                };
                assert!(decide().await.is_err(), "{damage:?} {action:?}");
                assert_eq!(stored_decisions(&f).await, 0, "{damage:?} {action:?}");
                assert_fenced(&f);

                // The same request goes through once the record is back.
                put_candidate_rows(&f, sound).await;
                f.manager.recover_tenant(TENANT, INCARNATION).await.unwrap();
                assert!(!decide().await.unwrap().replayed);
                assert_eq!(stored_decisions(&f).await, 1);
                f.state.jobs.shutdown().await;
            });
        }
    }
}

#[test]
fn a_decision_whose_source_job_cannot_be_read_is_not_stored_and_does_not_fence() {
    lifecycle(|| async {
        let f = fixture().await;
        f.faults.fail_next_read(JOB_ARCHIVE_COLLECTION);
        let unread = promote(&f, "latch-unread").await;
        assert!(matches!(unread, Err(CogniGraphError::BackendError(_))));
        assert_eq!(stored_decisions(&f).await, 0);
        f.manager.ensure_mutations_healthy(TENANT).unwrap();
        assert!(!promote(&f, "latch-unread").await.unwrap().replayed);
        f.state.jobs.shutdown().await;
    });
}
