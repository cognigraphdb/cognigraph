//! A signed policy can pin the oldest authority generation of evidence it
//! accepts. The approval signs the revision digest, so it pins the floor
//! too, and the first bundle on a channel can no longer choose an older
//! generation than the approver expected.

use super::read_cost::{seeded, stable};
use super::*;

#[test]
fn authority_generations_are_ordered_oldest_first_and_named_on_the_wire() {
    use AuthorityGeneration::*;
    let ordered = [M18, M19, M20, M21, M22, M23];
    assert!(ordered.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(serde_json::to_value(M21).unwrap(), json!("M21"));
    assert_eq!(
        serde_json::from_value::<AuthorityGeneration>(json!("M23")).unwrap(),
        M23
    );
    assert!(serde_json::from_value::<AuthorityGeneration>(json!("m23")).is_err());
    assert!(serde_json::from_value::<AuthorityGeneration>(json!(6)).is_err());
}

#[test]
fn the_minimum_refuses_only_older_generations() {
    use AuthorityGeneration::*;
    assert!(ensure_minimum_authority_generation(None, M18).is_ok());
    assert!(ensure_minimum_authority_generation(Some(M21), M21).is_ok());
    assert!(ensure_minimum_authority_generation(Some(M21), M23).is_ok());
    match ensure_minimum_authority_generation(Some(M21), M20) {
        Err(CogniGraphError::DocumentConflict(message)) => assert!(
            message.contains("M20") && message.contains("below the minimum M21"),
            "{message}"
        ),
        other => panic!("expected a conflict, got {other:?}"),
    }
}

/// A statement signed without the field keeps its exact bytes, so every
/// revision signed before it existed keeps its digest and signature.
#[test]
fn an_unpinned_policy_revision_serializes_without_the_field() {
    let payload = PolicyRevisionPayload {
        policy_revision_id: "revision".into(),
        target: stable(),
        resolved_policy: policy(),
        resolved_policy_digest: canonical_digest(&policy()).unwrap(),
        author_registration_id: "author-registration".into(),
        author_principal_id: "author".into(),
        signed_at_ms: 1,
        minimum_authority_generation: None,
    };
    let value = serde_json::to_value(&payload).unwrap();
    assert!(value.get("minimum_authority_generation").is_none());
    let pinned = PolicyRevisionPayload {
        minimum_authority_generation: Some(AuthorityGeneration::M22),
        ..payload
    };
    let value = serde_json::to_value(&pinned).unwrap();
    assert_eq!(value["minimum_authority_generation"], json!("M22"));
    assert_eq!(
        serde_json::from_value::<PolicyRevisionPayload>(value).unwrap(),
        pinned
    );
}

/// The three principals of a governed flow and a binding whose revision
/// pins `minimum`.
async fn pinned(
    state: &AppState,
    label: &str,
    minimum: Option<AuthorityGeneration>,
) -> (PolicyGovernanceBinding, TestGovernancePrincipal) {
    let root = SigningKeyMaterial::generate(KeyPurpose::TrustRoot).unwrap();
    state
        .promotions
        .configure_governance_root(Some(&root.public_key))
        .unwrap();
    let mut principals = Vec::new();
    for (purpose, role, name) in [
        (KeyPurpose::PolicyAuthor, Role::PolicyAuthor, "author"),
        (KeyPurpose::PolicyApprover, Role::PolicyApprover, "approver"),
        (KeyPurpose::Promoter, Role::Promoter, "promoter"),
    ] {
        principals.push(
            register_test_governance_principal(
                state,
                &root,
                purpose,
                role,
                &format!("{label}-{name}-principal"),
                &format!("{label}-{name}-user"),
            )
            .await,
        );
    }
    let promoter = principals.pop().unwrap();
    let approver = principals.pop().unwrap();
    let author = principals.pop().unwrap();
    let binding = pinned_policy_binding(state, author, approver, policy(), label, minimum).await;
    (binding, promoter)
}

/// Generation-M19 evaluation runs under `binding`, registered as evidence.
async fn register_m19(
    state: &AppState,
    label: &str,
    binding: &PolicyGovernanceBinding,
    promoter: &TestGovernancePrincipal,
) -> Result<PromotionMutation<PromotionEvidence>, CogniGraphError> {
    let baseline = governed_context(&format!("{label}-baseline"), binding);
    let candidate = governed_context(&format!("{label}-candidate"), binding);
    let request = RegisterEvidenceRequest {
        baseline_original_job_id: submit_evaluation(
            state,
            &format!("{label}-b1"),
            baseline.clone(),
        )
        .await,
        baseline_replay_job_id: submit_evaluation(state, &format!("{label}-b2"), baseline).await,
        candidate_original_job_id: submit_evaluation(
            state,
            &format!("{label}-c1"),
            candidate.clone(),
        )
        .await,
        candidate_replay_job_id: submit_evaluation(state, &format!("{label}-c2"), candidate).await,
        expected_head_decision_id: None,
    };
    state
        .promotions
        .register_evidence(
            TENANT,
            INCARNATION,
            promoter_actor(promoter),
            &format!("{label}-evidence"),
            request,
        )
        .await
}

#[test]
fn evidence_older_than_the_pinned_minimum_is_refused_at_registration() {
    lifecycle(|| async {
        let state = seeded("pinned-m20").await;
        let (binding, promoter) =
            pinned(&state, "pinned-m20", Some(AuthorityGeneration::M20)).await;
        let error = register_m19(&state, "pinned-m20", &binding, &promoter)
            .await
            .unwrap_err();
        match error {
            CogniGraphError::DocumentConflict(message) => assert!(
                message.contains("generation M19") && message.contains("minimum M20"),
                "{message}"
            ),
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert!(
            state
                .promotions
                .target_evidence(TENANT, INCARNATION, &stable())
                .await
                .unwrap()
                .is_empty(),
            "nothing was registered on the channel"
        );
        state.jobs.shutdown().await;
    });
}

#[test]
fn evidence_of_the_pinned_generation_is_registered_and_promoted() {
    lifecycle(|| async {
        let state = seeded("pinned-m19").await;
        let (binding, promoter) =
            pinned(&state, "pinned-m19", Some(AuthorityGeneration::M19)).await;
        let revision = state
            .promotions
            .list_policy_revisions(TENANT, INCARNATION, 20, None)
            .await
            .unwrap()
            .records
            .pop()
            .unwrap();
        assert_eq!(
            revision.minimum_authority_generation,
            Some(AuthorityGeneration::M19)
        );
        assert_eq!(
            revision.public_value().unwrap()["minimum_authority_generation"],
            json!("M19")
        );
        let evidence = register_m19(&state, "pinned-m19", &binding, &promoter)
            .await
            .unwrap()
            .record;
        let key = "pinned-m19-promote";
        let promotion = state
            .promotions
            .promote_signed(
                TENANT,
                INCARNATION,
                &evidence.id,
                promoter_actor(&promoter),
                key,
                signed_promote_intent(&promoter, &evidence, key, "meets the pinned generation"),
            )
            .await
            .unwrap();
        assert_eq!(promotion.record.action, PromotionAction::Promote);
        state.jobs.shutdown().await;
    });
}

/// The policy binding check returns the floor the revision pins, which the
/// decision path compares with the bundle's generation.
#[test]
fn the_binding_check_reports_the_pinned_minimum() {
    lifecycle(|| async {
        let state = seeded("pinned-binding").await;
        let (binding, _promoter) =
            pinned(&state, "pinned-binding", Some(AuthorityGeneration::M22)).await;
        let manager = &state.promotions;
        let _guard = manager.transition_lock.lock(TENANT).await;
        let minimum = manager
            .validate_policy_binding_locked(
                TENANT,
                INCARNATION,
                &stable(),
                &policy(),
                &binding,
                manager.accepted_now(),
            )
            .await
            .unwrap();
        assert_eq!(minimum, Some(AuthorityGeneration::M22));
        drop(_guard);
        state.jobs.shutdown().await;
    });
}
