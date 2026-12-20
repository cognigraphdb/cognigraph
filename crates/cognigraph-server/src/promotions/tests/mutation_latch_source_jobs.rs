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
    MissingJob,
    MissingBody,
    UnreadableBody,
    InputDigest,
    EmptyQuestions,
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
        Damage::MissingJob => rows[0].1 = None,
        Damage::MissingBody => rows[2].1 = None,
        Damage::UnreadableBody => {
            rows[2].1.as_mut().unwrap()["_execution"] = json!("garbage");
        }
        Damage::EmptyQuestions => {
            let questions = &mut rows[2].1.as_mut().unwrap()["_execution"]["eval"]["questions"];
            assert!(questions.as_array().is_some_and(|q| !q.is_empty()));
            *questions = json!([]);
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
        Damage::EmptyQuestions,
    ] {
        lifecycle(move || async move {
            let f = fixture().await;
            damage_candidate(&f, damage).await;
            let refused = register_over(&f, &f.candidate_job_id, "latch-damaged").await;
            let error = refused.map(|_| ()).unwrap_err();
            // Contradictions are conflicts, absent or unreadable bodies are unavailable.
            assert_eq!(
                matches!(error, CogniGraphError::DocumentConflict(_)),
                matches!(
                    damage,
                    Damage::UnmarkedArchive | Damage::InputDigest | Damage::EmptyQuestions
                ),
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
        Damage::EmptyQuestions,
        Damage::MissingJob,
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
                let err = decide().await.expect_err("damaged source was accepted");
                if damage == Damage::EmptyQuestions {
                    assert!(err.to_string().contains(&f.candidate_job_id), "{err}");
                }
                let expected = match damage {
                    Damage::MissingBody | Damage::UnreadableBody => 503,
                    Damage::MissingJob => 404,
                    _ => 409,
                };
                use axum::response::IntoResponse;
                assert_eq!(
                    crate::error::AppError(err)
                        .into_response()
                        .status()
                        .as_u16(),
                    expected,
                    "{damage:?} {action:?}"
                );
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

async fn archive_after_miss(f: &Fixture) {
    f.faults.missed.notified().await;
    let batch = f
        .state
        .jobs
        .archive_terminal(
            TENANT,
            INCARNATION,
            JobActor::request(None),
            Some(u64::MAX),
            Some(100),
            None,
            false,
            None,
        )
        .await
        .unwrap();
    assert_eq!(batch.archived, 4);
    f.faults.resume.notify_one();
}

#[test]
fn job_detail_survives_archival_between_lookups() {
    lifecycle(|| async {
        let f = fixture().await;
        f.faults
            .pause_miss
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let (r, _) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
            tokio::join!(
                f.state.jobs.get(TENANT, INCARNATION, &f.candidate_job_id),
                archive_after_miss(&f)
            )
        })
        .await
        .unwrap();
        assert!(r.unwrap().archived_at_ms.is_some());
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn first_decision_survives_archival_between_lookups() {
    for action in [PromotionAction::Promote, PromotionAction::Reject] {
        lifecycle(move || async move {
            let f = fixture().await;
            f.faults
                .pause_miss
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let (r, _) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
                tokio::join!(
                    f.manager.decide(
                        TENANT,
                        INCARNATION,
                        &f.evidence_id,
                        admin(),
                        "race",
                        action,
                        "a decision on the bundle".into(),
                        None,
                        None,
                        None
                    ),
                    archive_after_miss(&f)
                )
            })
            .await
            .unwrap();
            assert!(!r.unwrap().replayed);
            assert_eq!(stored_decisions(&f).await, 1);
            f.manager.ensure_mutations_healthy(TENANT).unwrap();
            f.state.jobs.shutdown().await;
        });
    }
}

#[test]
fn preflight_distinguishes_missing_unreadable_and_contradictory_evidence() {
    for damage in [
        Damage::MissingBody,
        Damage::UnreadableBody,
        Damage::InputDigest,
        Damage::EmptyQuestions,
    ] {
        lifecycle(move || async move {
            let f = fixture().await;
            damage_candidate(&f, damage).await;
            f.raw
                .ensure_collection("marker", CollectionType::Document)
                .await
                .unwrap();
            let input = json!({"collections":{"marker":{"type":"document","documents":{"m":{"flag":true}}}}});
            let err = f
                .manager
                .import_snapshot(TENANT, INCARNATION, input)
                .await
                .unwrap_err();
            if damage == Damage::EmptyQuestions {
                assert!(matches!(err, CogniGraphError::DocumentConflict(_)), "{err}");
                assert!(err.to_string().contains(&f.candidate_job_id));
            } else if damage == Damage::InputDigest {
                assert!(matches!(err, CogniGraphError::DocumentConflict(_)), "{err}");
                assert!(err.to_string().contains("input digest mismatch"));
            } else {
                assert!(
                    err.to_string().contains(&format!(
                        "{}/{}",
                        crate::jobs::JOB_BODIES_COLLECTION,
                        f.candidate_job_id
                    )),
                    "{err}"
                );
                assert!(matches!(err, CogniGraphError::UnreadableRecord(_)));
            }
            assert!(f.raw.get_document("marker", "m").await.unwrap().is_none());
            f.state.jobs.shutdown().await;
        });
    }
}

#[test]
fn preflight_refuses_incoming_orphan_before_writing() {
    lifecycle(|| async {
        let f = fixture().await;
        let mut header = candidate_rows(&f).await[0].1.take().unwrap();
        let key = "d".repeat(64);
        header["_key"] = json!(key);
        header["id"] = json!(key);
        f.raw
            .ensure_collection("marker", CollectionType::Document)
            .await
            .unwrap();
        let input = json!({"collections":{
            "marker":{"type":"document","documents":{"m":{"flag":true}}},
            (JOBS_COLLECTION):{"type":"document","documents":{(key):header}}
        }});
        let err = f
            .manager
            .import_snapshot(TENANT, INCARNATION, input)
            .await
            .unwrap_err();
        assert!(
            matches!(err, CogniGraphError::DocumentConflict(_))
                && err.to_string().contains("has no stored body"),
            "{err}"
        );
        assert!(f.raw.get_document("marker", "m").await.unwrap().is_none());
        f.state.jobs.shutdown().await;
    });
}

#[test]
fn reconciliation_distinguishes_stored_questions_from_bad_input() {
    lifecycle(|| async {
        let f = fixture().await;
        let sound = damage_candidate(&f, Damage::EmptyQuestions).await;
        let mut damaged = candidate_rows(&f).await;
        // The verified-artifact generation checks the spec during recovery,
        // before any receipt or evidence binding is examined.
        let header = damaged[0].1.as_mut().unwrap();
        header["schema_version"] = json!(2);
        let mut incoming = header.clone();
        let body = damaged[2].1.as_mut().unwrap();
        body["_execution"]["promotion_context"]["schema_version"] =
            json!(M21_PROMOTION_CONTEXT_SCHEMA_VERSION);
        incoming
            .as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        let job = serde_json::from_value(incoming).unwrap();
        let jobs = &f.state.jobs;
        assert!(matches!(
            jobs.validate_snapshot_job(
                TENANT,
                INCARNATION,
                &f.candidate_job_id,
                &job,
                false,
                crate::jobs::JobOrigins {
                    header: crate::jobs::JobOrigin::Incoming,
                    body: crate::jobs::JobOrigin::Incoming
                }
            ),
            Err(CogniGraphError::ValidationError(_))
        ));
        put_candidate_rows(&f, damaged).await;
        let result = jobs.reconcile(TENANT, INCARNATION, true, 100, None).await;
        let error = result.expect_err("invalid stored specification");
        assert!(
            matches!(&error, CogniGraphError::DocumentConflict(reason) if reason.contains(&f.candidate_job_id)),
            "{error}"
        );
        put_candidate_rows(&f, sound).await;
        jobs.reconcile(TENANT, INCARNATION, true, 100, None)
            .await
            .unwrap();
        jobs.shutdown().await;
    });
}
