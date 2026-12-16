//! Moving a space to the current materializer when its signed head is a
//! rollback. The restored candidate itself cannot be promoted over itself.
//! The same construction content under a new candidate identity can.

use super::*;

pub(super) struct Restored<'a> {
    pub cas_root: &'a Path,
    pub root: &'a str,
    pub binding: &'a PolicyGovernanceBinding,
    pub attestor: &'a TestGovernancePrincipal,
    pub author: &'a TestGovernancePrincipal,
    pub approver: &'a TestGovernancePrincipal,
    pub promoter: &'a TestGovernancePrincipal,
    /// The context of the restored candidate and its two evaluations.
    pub context: &'a PromotionContext,
    pub runs: [&'a str; 2],
    pub deployed: &'a crate::materialized_repairs::SemanticRepairDeploymentDecision,
}

/// Runs on a copy of `source`, whose head is the signed rollback.
pub(super) async fn check(source: &dyn GraphBackend, restored: Restored<'_>) {
    let raw = Arc::new(NativeBackend::new());
    let mut state = AppState::new_shared(raw.clone());
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(restored.cas_root, 1_u64 << 30).unwrap(),
    ));
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
    let manager = state.promotions.clone();
    manager
        .configure_governance_root(Some(restored.root))
        .unwrap();
    manager
        .import_snapshot(TENANT, INCARNATION, source.export_snapshot().await.unwrap())
        .await
        .unwrap();
    let target = &restored.context.target;
    let head = manager
        .current(TENANT, INCARNATION, target)
        .await
        .unwrap()
        .unwrap();
    let promoter = restored.promoter;
    let register = async |label: &str, context: &PromotionContext| {
        let original = submit_evaluation(&state, &format!("{label}-1"), context.clone()).await;
        let replay = submit_evaluation(&state, &format!("{label}-2"), context.clone()).await;
        manager
            .register_evidence(
                TENANT,
                INCARNATION,
                promoter_actor(promoter),
                label,
                RegisterEvidenceRequest {
                    candidate_original_job_id: original,
                    candidate_replay_job_id: replay,
                    baseline_original_job_id: restored.runs[0].into(),
                    baseline_replay_job_id: restored.runs[1].into(),
                    expected_head_decision_id: Some(head.applied_decision_id.clone()),
                },
            )
            .await
            .unwrap()
            .record
    };
    let promote = async |evidence: &PromotionEvidence, key: &str| {
        let intent = signed_promote_intent(promoter, evidence, key, "adopt the materializer");
        manager
            .promote_signed(
                TENANT,
                INCARNATION,
                &evidence.id,
                promoter_actor(promoter),
                key,
                intent,
            )
            .await
    };

    // The restored candidate, unchanged: evaluated again, it is its own
    // baseline, and the signed promotion does not move the head.
    let unchanged = register("restored-unchanged", restored.context).await;
    let comparability = &unchanged.gates.baseline_comparability;
    assert!(!comparability.passed);
    let reasons = serde_json::to_string(comparability).unwrap();
    assert!(reasons.contains("identical to baseline"), "{reasons}");
    let blocked = promote(&unchanged, "promote-unchanged").await.unwrap();
    assert!(blocked.record.resulting_selection.is_none());
    let after = manager.current(TENANT, INCARNATION, target).await.unwrap();
    assert_eq!(after.unwrap(), head);

    // The same content under a new identity, based on the rollback decision.
    let context = stored_reproducible_context_variant(
        &state,
        restored.cas_root,
        restored.attestor,
        "restored-renewed",
        restored.binding,
        restored.context.artifact_attestations.as_ref(),
        false,
        false,
        false,
        ReproducibleContextVariant::SupplyAndDistribute,
    )
    .await;
    let candidate = stored_construction_candidate(&state, restored.cas_root, &context).await;
    let mut renamed = candidate.clone();
    renamed.id = restored.context.candidate.id.clone();
    assert_eq!(
        canonical_digest(&renamed).unwrap(),
        restored.context.candidate.candidate_digest,
        "only the identity of the candidate changed"
    );
    let revision = create_test_semantic_repair_revision(
        &state,
        restored.author,
        target,
        Some(&head.applied_decision_id),
        candidate,
        "restored-renewed-revision",
    )
    .await;
    approve_test_semantic_repair_revision(
        &state,
        restored.approver,
        &revision,
        "restored-renewed-approval",
    )
    .await;
    let evidence = register("restored-renewed", &context).await;
    let decision = promote(&evidence, "promote-renewed").await.unwrap().record;
    let head = manager
        .current(TENANT, INCARNATION, target)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(head.applied_decision_id, decision.id);

    let generation = manager
        .build_semantic_repair_generation(
            state.artifact_cas.as_deref().unwrap(),
            TENANT,
            INCARNATION,
            promoter.actor.clone(),
            "restored-renewed-build",
            BuildSemanticRepairGenerationRequest {
                target: target.clone(),
                expected_promotion_head_decision_id: decision.id,
            },
        )
        .await
        .unwrap()
        .record;
    let key = "restored-renewed-activation";
    let intent = signed_semantic_repair_deployment_intent(
        promoter,
        &generation,
        &head,
        SemanticRepairDeploymentAction::Activate,
        Some(&restored.deployed.deployment_decision_id),
        None,
        key,
        "adopt the current materializer",
    );
    let id = &generation.semantic_repair_generation_id;
    let deployed = manager
        .deploy_semantic_repair_generation(
            TENANT,
            INCARNATION,
            promoter.actor.clone(),
            key,
            id,
            intent,
        )
        .await
        .unwrap();
    assert_eq!(&deployed.decision.semantic_repair_generation_id, id);
    assert_deployed_rows(raw.as_ref(), &generation).await;
    state.jobs.shutdown().await;
}
