//! One M26 chain validation reads each record once, and a repeated
//! deployment head read reuses the validated chains. Run against the
//! lifecycle scenario's four deployment decisions over three generations.

use super::*;
use crate::materialized_repairs::SemanticRepairGenerationRecord;

pub(super) async fn assert_one_read_per_record(
    manager: &PromotionManager,
    generations: [&SemanticRepairGenerationRecord; 3],
) {
    manager.validated.invalidate(TENANT);
    let counts = || {
        let metrics = &manager.metrics;
        (
            metrics.m26_deployment_validations.load(Ordering::Relaxed),
            metrics.m26_generation_validations.load(Ordering::Relaxed),
            metrics.evidence_loads.load(Ordering::Relaxed),
            metrics.decision_loads.load(Ordering::Relaxed),
        )
    };
    let distinct = |field: fn(&SemanticRepairGenerationRecord) -> &String| {
        generations
            .iter()
            .map(|generation| field(generation).clone())
            .collect::<BTreeSet<_>>()
            .len() as u64
    };
    let distinct_evidence = distinct(|generation| &generation.source_evidence_id);
    // The generations' promotion decisions, plus the current head's.
    let distinct_decisions = distinct(|generation| &generation.promotion_head_decision_id);

    let before = counts();
    manager
        .current_semantic_repair_deployment(TENANT, INCARNATION, SPACE)
        .await
        .unwrap();
    let first = counts();
    assert_eq!(first.0 - before.0, 4, "every deployment decision");
    assert_eq!(first.1 - before.1, 3, "each generation once");
    assert!(
        first.2 - before.2 <= distinct_evidence + 1,
        "each evidence record once: {} loads for {distinct_evidence} generations' evidence",
        first.2 - before.2
    );
    assert!(
        first.3 - before.3 <= distinct_decisions + 1,
        "each decision once: {} loads for {distinct_decisions} generations' decisions",
        first.3 - before.3
    );

    manager
        .current_semantic_repair_deployment(TENANT, INCARNATION, SPACE)
        .await
        .unwrap();
    let second = counts();
    assert_eq!(second.0, first.0, "no deployment decision revalidated");
    assert_eq!(second.1 - first.1, 1, "only the deployed generation");
}
