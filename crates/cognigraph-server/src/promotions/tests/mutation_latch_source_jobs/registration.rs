//! Refusing an evidence request and blocking further writes are distinct outcomes.
use super::*;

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
            let sound = damage_candidate(&f, damage).await;
            let evidence = || f.raw.list_documents(EVIDENCE_COLLECTION, None, None);
            let before = evidence().await.unwrap();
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
            assert_eq!(evidence().await.unwrap(), before);
            put_candidate_rows(&f, sound).await;
            f.manager.recover_tenant(TENANT, INCARNATION).await.unwrap();
            f.manager.ensure_mutations_healthy(TENANT).unwrap();
            f.state.jobs.shutdown().await;
        });
    }
}

#[test]
fn an_unusable_result_refuses_evidence_without_blocking_other_requests() {
    lifecycle(|| async {
        let f = fixture().await;
        let evidence = || f.raw.list_documents(EVIDENCE_COLLECTION, None, None);
        let before = evidence().await.unwrap();
        let original = candidate_rows(&f).await;
        for missing in [true, false] {
            let mut rows = original.clone();
            let header = rows[0].1.as_mut().unwrap();
            if missing {
                header.as_object_mut().unwrap().remove("result");
            } else {
                header["result"]["space_type"] = json!("other");
            }
            put_candidate_rows(&f, rows).await;
            let refused = register_over(&f, &f.candidate_job_id, "bad-result").await;
            assert!(matches!(refused, Err(CogniGraphError::DocumentConflict(_))));
            assert_eq!(evidence().await.unwrap(), before);
            f.manager.health().unwrap();
            let next = register_over(&f, &"d".repeat(64), "absent").await;
            assert!(matches!(
                next,
                Err(CogniGraphError::DocumentNotFound { .. })
            ));
        }
        put_candidate_rows(&f, original).await;
        f.state.jobs.shutdown().await;
    });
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
fn a_job_without_a_usable_context_refuses_evidence_without_blocking_writes() {
    lifecycle(|| async {
        let f = fixture().await;
        let evidence = || f.raw.list_documents(EVIDENCE_COLLECTION, None, None);
        let before = evidence().await.unwrap();
        let original = candidate_rows(&f).await;
        for (change, reason) in [
            ("no context", "no frozen"),
            (
                "other schema",
                "does not match its promotion-context generation",
            ),
        ] {
            let mut rows = original.clone();
            if change == "no context" {
                rows[2].1.as_mut().unwrap()["_execution"]["promotion_context"] = Value::Null;
            } else {
                rows[0].1.as_mut().unwrap()["schema_version"] = json!(999);
            }
            put_candidate_rows(&f, rows).await;
            let refused = register_over(&f, &f.candidate_job_id, "bad-context").await;
            assert!(
                matches!(&refused, Err(CogniGraphError::DocumentConflict(message))
                    if message.contains(reason)),
                "{change}: {:?}",
                refused.map(|_| ())
            );
            assert_eq!(evidence().await.unwrap(), before, "{change}");
            f.manager.health().unwrap();
        }
        put_candidate_rows(&f, original).await;
        assert_mutations_accepted(&f, "context-refusals-leave-writes").await;
        f.state.jobs.shutdown().await;
    });
}

// Exercise the served contract and the write block on the same legacy
// evaluation. A verified artifact receipt can itself contradict a result.
#[test]
fn evidence_result_conflicts_match_the_served_contract() {
    use axum::response::IntoResponse;
    for (field, value, condition, blocks) in [
        (
            "/recall/found",
            json!("bad"),
            "a count of the wrong type",
            false,
        ),
        (
            "/missing",
            json!([false]),
            "a fact list of the wrong type",
            false,
        ),
        (
            "/recall/found",
            json!(10_000),
            "counts above their totals",
            true,
        ),
        (
            "/missing",
            json!(["extra"]),
            "fact lists inconsistent with their counts",
            true,
        ),
    ] {
        lifecycle(move || async move {
            let f = fixture().await;
            let evidence = || f.raw.list_documents(EVIDENCE_COLLECTION, None, None);
            let before = evidence().await.unwrap();
            let original = candidate_rows(&f).await;
            let mut rows = original.clone();
            *rows[0].1.as_mut().unwrap()["result"]
                .pointer_mut(field)
                .unwrap() = value;
            put_candidate_rows(&f, rows).await;
            let status = |err| {
                crate::error::AppError(err)
                    .into_response()
                    .status()
                    .as_u16()
            };
            let refused = register_over(&f, &f.candidate_job_id, "invalid-result").await;
            assert_eq!(status(refused.map(|_| ()).unwrap_err()), 409);
            assert_eq!(evidence().await.unwrap(), before);
            assert_eq!(f.manager.health().is_err(), blocks);
            let next = register_over(&f, &"d".repeat(64), "absent").await;
            let code = status(next.map(|_| ()).unwrap_err());
            assert_eq!(code, if blocks { 503 } else { 404 });
            let admin = f
                .manager
                .operator_status(TENANT, INCARNATION)
                .await
                .unwrap();
            let later = register_over(&f, &"d".repeat(64), "absent-2").await;
            let after = status(later.map(|_| ()).unwrap_err());
            assert_eq!(evidence().await.unwrap(), before);
            // The status scan also validates the evidence that already names this job.
            assert_eq!(admin["healthy"], false);
            assert!(admin["health_error"].is_string());
            assert_eq!(after, 503);
            put_candidate_rows(&f, original).await;
            assert_fenced(&f);
            f.manager.recover_tenant(TENANT, INCARNATION).await.unwrap();
            f.manager.health().unwrap();
            let next = register_over(&f, &"d".repeat(64), "after-recovery").await;
            assert_eq!(status(next.map(|_| ()).unwrap_err()), 404);
            f.state.jobs.shutdown().await;
            let api: Value = serde_json::from_str(crate::edition::OPENAPI).unwrap();
            let description = api["paths"]["/api/promotions/evidence"]["post"]["responses"]["409"]
                ["description"]
                .as_str()
                .unwrap();
            let outcome = if code == 503 {
                "block new promotion writes"
            } else {
                "leave writes available"
            };
            assert!(
                description
                    .split(". ")
                    .any(|sentence| sentence.contains(condition) && sentence.contains(outcome)),
                "{condition} should {outcome}: {description}"
            );
        });
    }
}
