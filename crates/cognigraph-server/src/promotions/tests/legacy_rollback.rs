//! A deployment history valid before same-promotion rebuilds became transparent
//! to rollback. Use a fork so that the ordinary B → A case also runs.

use super::*;
use crate::materialized_repairs::SemanticRepairDeploymentDecision;

pub(super) async fn check(
    source: &dyn GraphBackend,
    root: &str,
    promoter: &TestGovernancePrincipal,
    evidence: &PromotionEvidence,
    legacy: &SemanticRepairGenerationRecord,
    mut decision: SemanticRepairDeploymentDecision,
    current: &SemanticRepairDeploymentDecision,
) {
    let raw = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(raw.clone());
    let manager = &state.promotions;
    manager.configure_governance_root(Some(root)).unwrap();
    manager
        .import_snapshot(TENANT, INCARNATION, source.export_snapshot().await.unwrap())
        .await
        .unwrap();
    let target = &legacy.target;
    let a = manager
        .current(TENANT, INCARNATION, target)
        .await
        .unwrap()
        .unwrap();
    let key = "restore-b-without-deploying-a";
    manager
        .rollback_signed(
            TENANT,
            INCARNATION,
            target,
            promoter_actor(promoter),
            key,
            signed_rollback_intent(
                promoter,
                evidence,
                &a.applied_decision_id,
                key,
                "restore B authority",
            ),
        )
        .await
        .unwrap();
    let b = manager
        .current(TENANT, INCARNATION, target)
        .await
        .unwrap()
        .unwrap();
    let key = "restore-retained-b-v1";
    let id = &legacy.semantic_repair_generation_id;
    let intent = signed_semantic_repair_deployment_intent(
        promoter,
        legacy,
        &b,
        SemanticRepairDeploymentAction::Rollback,
        Some(&current.deployment_decision_id),
        Some(id),
        key,
        "legacy rollback to the immediate predecessor",
    );
    // Historical read compatibility must never change admission of a new act.
    let attempt = || {
        manager.deploy_semantic_repair_generation(
            TENANT,
            INCARNATION,
            promoter.actor.clone(),
            key,
            id,
            intent.clone(),
        )
    };
    assert!(matches!(
        attempt().await,
        Err(CogniGraphError::DocumentConflict(_))
    ));

    // Reconstruct the old signed fourth act using the retained B v1 deployment.
    let payload = &intent.statement.payload;
    decision.action = payload.requested_action;
    decision.idempotency_key_hash = payload.idempotency_key_hash.clone();
    decision.deployment_decision_id = new_record_id(
        TENANT,
        INCARNATION,
        "semantic-repair-deployment",
        &decision.idempotency_key_hash,
    );
    decision.key = scoped_key(
        TENANT,
        INCARNATION,
        "m26d",
        &decision.deployment_decision_id,
    );
    decision.promotion_head_decision_id = b.applied_decision_id;
    decision.promotion_head_projection_digest = b.projection_digest;
    decision.expected_deployment_head_decision_id =
        payload.expected_deployment_head_decision_id.clone();
    decision.predecessor_deployment_decision_id =
        payload.expected_deployment_head_decision_id.clone();
    decision.resulting_selection.generation = current.resulting_selection.generation + 1;
    decision
        .resulting_selection
        .prior_semantic_repair_generation_id = Some(current.semantic_repair_generation_id.clone());
    decision.reason = payload.reason.clone();
    decision.created_at_ms = payload.signed_at_ms;
    decision.deployment_intent.statement = intent.statement.clone();
    decision.deployment_intent.promoter_signature = intent.promoter_signature.clone();
    decision.request_digest =
        canonical_digest(&json!({"actor":promoter.actor,"authorization":intent})).unwrap();
    decision.deployment_decision_digest =
        record_digest(&decision, "deployment_decision_digest").unwrap();
    raw.create_document(
        SEMANTIC_REPAIR_DEPLOYMENT_DECISIONS_COLLECTION,
        serde_json::to_value(&decision).unwrap(),
    )
    .await
    .unwrap();
    manager.validated.invalidate(TENANT);
    manager.recover_tenant(TENANT, INCARNATION).await.unwrap();
    assert_deployed_rows(raw.as_ref(), legacy).await;
    let replay = attempt().await.unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.decision, decision);
    assert_eq!(
        replay
            .decision
            .public_value()
            .unwrap()
            .pointer("/deployment_intent/statement/payload/rollback_target_generation_id")
            .and_then(serde_json::Value::as_str),
        Some(id.as_str())
    );
    let restored = AppState::new(NativeBackend::new());
    restored
        .promotions
        .configure_governance_root(Some(root))
        .unwrap();
    restored
        .promotions
        .import_snapshot(TENANT, INCARNATION, raw.export_snapshot().await.unwrap())
        .await
        .unwrap();
    assert_eq!(
        restored
            .promotions
            .current_semantic_repair_deployment(TENANT, INCARNATION, SPACE)
            .await
            .unwrap(),
        Some(replay.head)
    );
    restored.jobs.shutdown().await;
    state.jobs.shutdown().await;
}
