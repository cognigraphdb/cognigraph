//! The word-bounded deriver revision: each consumption-plan generation also
//! admits a plan pinning deriver version 4, whose grounding counts an entity
//! surface only at word boundaries, in the sentence gate and at the edges of
//! a template trigger. The earlier plans stay pinned and verifiable.

use super::*;

#[test]
fn checked_word_bounded_plans_match_the_supported_contracts() {
    let m22: ArtifactConsumptionPlan = serde_json::from_str(include_str!(
        "../../../../../docs/examples/m22-word-bounded-derivation-plan.json"
    ))
    .unwrap();
    assert_eq!(m22, ArtifactConsumptionPlan::supported_v2_word_bounded());
    m22.validate().unwrap();
    let m23: ArtifactConsumptionPlan = serde_json::from_str(include_str!(
        "../../../../../docs/examples/m23-word-bounded-preparation-plan.json"
    ))
    .unwrap();
    assert_eq!(m23, ArtifactConsumptionPlan::supported_v3_word_bounded());
    m23.validate().unwrap();

    for (plan, earlier) in [
        (&m22, ArtifactConsumptionPlan::supported_v2()),
        (&m22, ArtifactConsumptionPlan::supported_v2_line_aware()),
        (&m22, ArtifactConsumptionPlan::supported_v2_negation_forms()),
        (&m23, ArtifactConsumptionPlan::supported_v3()),
        (&m23, ArtifactConsumptionPlan::supported_v3_line_aware()),
        (&m23, ArtifactConsumptionPlan::supported_v3_negation_forms()),
    ] {
        earlier.validate().unwrap();
        assert_ne!(plan.plan_digest, earlier.plan_digest);
    }
    for plan in [&m22, &m23] {
        assert_eq!(
            plan.derivation.as_deref().unwrap().grounding_revision(),
            GroundingRevision::V4
        );
    }
    // Generation 3 keeps the line-aware preparer under the new deriver.
    assert_eq!(
        m23.preparation.as_deref().unwrap(),
        ArtifactConsumptionPlan::supported_v3_line_aware()
            .preparation
            .as_deref()
            .unwrap()
    );
}

fn redigest(mut plan: ArtifactConsumptionPlan) -> ArtifactConsumptionPlan {
    plan.plan_digest = record_digest(&plan, "plan_digest").unwrap();
    plan
}

#[test]
fn deriver_version_four_pairs_only_with_the_line_aware_preparer() {
    let mut v1_preparer_v4_deriver = ArtifactConsumptionPlan::supported_v3();
    v1_preparer_v4_deriver.derivation = ArtifactConsumptionPlan::supported_v3_word_bounded()
        .derivation
        .clone();
    let error = redigest(v1_preparer_v4_deriver)
        .validate()
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("does not match a pinned local-CAS loader"),
        "{error}"
    );
}

#[test]
fn deriver_version_four_names_grounding_revision_four() {
    assert_eq!(
        grounding_revision_for_deriver("4").unwrap(),
        GroundingRevision::V4
    );
    assert!(grounding_revision_for_deriver("5").is_err());

    // Version 4 with another version's semantics is not a pinned plan.
    let mut derivation = ArtifactConsumptionPlan::supported_v2_word_bounded()
        .derivation
        .as_deref()
        .unwrap()
        .clone();
    derivation.deriver_version = "3".into();
    derivation.plan_digest = record_digest(&derivation, "plan_digest").unwrap();
    assert!(derivation.validate().is_err());
}
