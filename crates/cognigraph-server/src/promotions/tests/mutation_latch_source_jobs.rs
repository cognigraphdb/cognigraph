//! The promotion mutation latch over the source jobs of evidence: a damaged
//! job refuses the registration or decision that reads it and latches; a
//! caller's mistake or a failed store read does not.

use super::mutation_latch::{Fixture, assert_fenced, assert_mutations_accepted, fixture, promote};
use super::*;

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
