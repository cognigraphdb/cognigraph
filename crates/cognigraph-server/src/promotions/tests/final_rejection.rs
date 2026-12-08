//! A rejection is final for its evidence: no later decision, by any
//! promoter or key, may act on the same bundle. New evidence has to be
//! registered instead. An identical replay of the rejection still answers.

use super::read_cost::{register, seeded, stable};
use super::*;

fn assert_rejected_final(result: Result<PromotionMutation<PromotionDecision>, CogniGraphError>) {
    match result {
        Err(CogniGraphError::DocumentConflict(message)) => assert!(
            message.contains("was rejected") && message.contains("register new evidence"),
            "{message}"
        ),
        other => panic!("expected the final-rejection conflict, got {other:?}"),
    }
}

async fn reject(
    manager: &PromotionManager,
    evidence_id: &str,
    key: &str,
) -> Result<PromotionMutation<PromotionDecision>, CogniGraphError> {
    manager
        .decide(
            TENANT,
            INCARNATION,
            evidence_id,
            admin(),
            key,
            PromotionAction::Reject,
            "the candidate is not wanted".into(),
            None,
            None,
            None,
        )
        .await
}

#[test]
fn a_rejected_bundle_cannot_be_promoted_or_decided_again() {
    lifecycle(|| async {
        let state = seeded("final-reject").await;
        let manager = state.promotions.clone();
        let evidence = register(&state, "final-reject").await.unwrap().record;
        assert!(evidence.gates.overall_passed);

        let rejection = reject(&manager, &evidence.id, "final-reject-once")
            .await
            .unwrap();
        assert_eq!(rejection.record.action, PromotionAction::Reject);
        assert!(!rejection.replayed);

        assert_rejected_final(
            manager
                .promote(
                    TENANT,
                    INCARNATION,
                    &evidence.id,
                    admin(),
                    "final-reject-then-promote",
                    PromoteRequest {
                        expected_head_decision_id: None,
                        reason: "promote after the rejection".into(),
                    },
                )
                .await,
        );
        assert_rejected_final(reject(&manager, &evidence.id, "final-reject-twice").await);

        // The identical request is a replay of the stored rejection.
        let replay = reject(&manager, &evidence.id, "final-reject-once")
            .await
            .unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.record, rejection.record);

        assert!(
            manager
                .current(TENANT, INCARNATION, &stable())
                .await
                .unwrap()
                .is_none(),
            "no head after a refused promotion"
        );
        state.jobs.shutdown().await;
    });
}

#[test]
fn a_signed_rejection_is_final_for_every_promoter() {
    lifecycle(|| async {
        let state = seeded("signed-final-reject").await;
        let manager = state.promotions.clone();
        let (binding, promoter, root) = governed_policy_binding(&state).await;
        let second_promoter = register_test_governance_principal(
            &state,
            &root,
            KeyPurpose::Promoter,
            Role::Promoter,
            "second-promoter-principal",
            "second-promoter-user",
        )
        .await;
        let baseline = governed_context("signed-final-baseline", &binding);
        let candidate = governed_context("signed-final-candidate", &binding);
        let evidence = manager
            .register_evidence(
                TENANT,
                INCARNATION,
                promoter_actor(&promoter),
                "signed-final-evidence",
                RegisterEvidenceRequest {
                    baseline_original_job_id: submit_evaluation(
                        &state,
                        "signed-final-b1",
                        baseline.clone(),
                    )
                    .await,
                    baseline_replay_job_id: submit_evaluation(&state, "signed-final-b2", baseline)
                        .await,
                    candidate_original_job_id: submit_evaluation(
                        &state,
                        "signed-final-c1",
                        candidate.clone(),
                    )
                    .await,
                    candidate_replay_job_id: submit_evaluation(
                        &state,
                        "signed-final-c2",
                        candidate,
                    )
                    .await,
                    expected_head_decision_id: None,
                },
            )
            .await
            .unwrap()
            .record;
        assert!(evidence.gates.overall_passed);

        let reject_key = "signed-final-reject";
        manager
            .reject_signed(
                TENANT,
                INCARNATION,
                &evidence.id,
                promoter_actor(&promoter),
                reject_key,
                signed_reject_intent(&promoter, &evidence, reject_key, "reject the candidate"),
            )
            .await
            .unwrap();

        for (principal, key) in [
            (&promoter, "signed-final-promote-same"),
            (&second_promoter, "signed-final-promote-other"),
        ] {
            assert_rejected_final(
                manager
                    .promote_signed(
                        TENANT,
                        INCARNATION,
                        &evidence.id,
                        promoter_actor(principal),
                        key,
                        signed_promote_intent(principal, &evidence, key, "promote it anyway"),
                    )
                    .await,
            );
        }
        assert!(
            manager
                .current(TENANT, INCARNATION, &stable())
                .await
                .unwrap()
                .is_none()
        );
        state.jobs.shutdown().await;
    });
}

/// A bundle rejected after it left the head cannot be rolled back to.
#[test]
fn a_rejected_bundle_is_not_a_rollback_target() {
    lifecycle(|| async {
        let state = seeded("final-rollback").await;
        let manager = state.promotions.clone();
        let evidence_a = register(&state, "final-rollback").await.unwrap().record;
        let promotion_a = manager
            .promote(
                TENANT,
                INCARNATION,
                &evidence_a.id,
                admin(),
                "final-rollback-promote-a",
                PromoteRequest {
                    expected_head_decision_id: None,
                    reason: "candidate A passed".into(),
                },
            )
            .await
            .unwrap()
            .record;
        let candidate_a = &evidence_a.runs[0].source.job_id;
        let candidate_a_replay = &evidence_a.runs[1].source.job_id;
        let candidate_b = promotion_context("candidate-b", &eval_spec());
        let evidence_b = manager
            .register_evidence(
                TENANT,
                INCARNATION,
                admin(),
                "final-rollback-evidence-b",
                RegisterEvidenceRequest {
                    candidate_original_job_id: submit_evaluation(
                        &state,
                        "final-rollback-next-c1",
                        candidate_b.clone(),
                    )
                    .await,
                    candidate_replay_job_id: submit_evaluation(
                        &state,
                        "final-rollback-next-c2",
                        candidate_b,
                    )
                    .await,
                    baseline_original_job_id: candidate_a.clone(),
                    baseline_replay_job_id: candidate_a_replay.clone(),
                    expected_head_decision_id: Some(promotion_a.id.clone()),
                },
            )
            .await
            .unwrap()
            .record;
        let promotion_b = manager
            .promote(
                TENANT,
                INCARNATION,
                &evidence_b.id,
                admin(),
                "final-rollback-promote-b",
                PromoteRequest {
                    expected_head_decision_id: Some(promotion_a.id.clone()),
                    reason: "candidate B passed against A".into(),
                },
            )
            .await
            .unwrap()
            .record;
        reject(&manager, &evidence_a.id, "final-rollback-reject-a")
            .await
            .unwrap();

        assert_rejected_final(
            manager
                .rollback(
                    TENANT,
                    INCARNATION,
                    &stable(),
                    admin(),
                    "final-rollback-to-a",
                    RollbackRequest {
                        expected_head_decision_id: promotion_b.id.clone(),
                        to_evidence_id: evidence_a.id.clone(),
                        reason: "restore candidate A".into(),
                    },
                )
                .await,
        );
        assert_eq!(
            manager
                .current(TENANT, INCARNATION, &stable())
                .await
                .unwrap()
                .unwrap()
                .applied_decision_id,
            promotion_b.id
        );
        state.jobs.shutdown().await;
    });
}
