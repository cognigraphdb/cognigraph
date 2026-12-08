//! Rebuilding a stored semantic repair generation under a new key.

use super::*;

/// A rebuild of the same generation under a new key, by the same promoter
/// after a lost response or by a second promoter, gets the stored generation
/// back as a replay. Per-request fields and the seal over them do not make a
/// different generation; a different impact or projection under the same
/// identity does, and still conflicts.
pub(super) async fn assert_rebuilds_under_new_keys_replay(
    manager: &PromotionManager,
    cas: &LocalArtifactCas,
    request: &BuildSemanticRepairGenerationRequest,
    generation: &SemanticRepairGenerationRecord,
    promoter: &GovernanceActor,
    second_promoter: &GovernanceActor,
) {
    for (actor, key) in [
        (promoter.clone(), "m26-build-generation-a-retry"),
        (
            second_promoter.clone(),
            "m26-build-generation-a-second-promoter",
        ),
    ] {
        let rebuilt = manager
            .build_semantic_repair_generation(cas, TENANT, INCARNATION, actor, key, request.clone())
            .await
            .unwrap_or_else(|error| panic!("rebuild under `{key}`: {error}"));
        assert!(rebuilt.replayed, "rebuild under `{key}` was not a replay");
        assert_eq!(&rebuilt.record, generation);
    }

    let mut other_request = generation.clone();
    other_request.created_at_ms += 1;
    other_request.created_by = second_promoter.clone();
    other_request.idempotency_key_hash = "sha256:other-key".into();
    other_request.request_digest = "sha256:other-request".into();
    other_request.canonical_record_bytes += 1;
    other_request.semantic_repair_generation_digest = "sha256:other-seal".into();
    assert!(generation.same_generation_as(&other_request));
    let mut other_impact = generation.clone();
    other_impact.impact.added_count += 1;
    assert!(!generation.same_generation_as(&other_impact));
    let mut other_projection = generation.clone();
    other_projection.projection.semantic_facts.pop();
    assert!(!generation.same_generation_as(&other_projection));
}
