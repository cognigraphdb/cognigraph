//! The M26 generation record: the projection of the derived graph, its
//! impact against the baseline and the record that binds them, built and
//! validated as one CPU stage off the async workers.

use super::*;

/// The four evaluation sources of the pinned evidence, their candidate
/// receipts and the derivation receipt of each.
pub(super) struct GenerationSources<'a> {
    pub(super) candidate_original: &'a crate::promotions::PromotionEvaluationSource,
    pub(super) candidate_replay: &'a crate::promotions::PromotionEvaluationSource,
    pub(super) candidate_original_receipt:
        &'a crate::artifact_consumption::ArtifactConsumptionReceipt,
    pub(super) candidate_replay_receipt:
        &'a crate::artifact_consumption::ArtifactConsumptionReceipt,
    pub(super) candidate_derivation: &'a crate::artifact_consumption::CorpusGraphDerivationReceipt,
    pub(super) candidate_replay_derivation:
        &'a crate::artifact_consumption::CorpusGraphDerivationReceipt,
    pub(super) baseline_derivation: &'a crate::artifact_consumption::CorpusGraphDerivationReceipt,
    pub(super) baseline_replay_derivation:
        &'a crate::artifact_consumption::CorpusGraphDerivationReceipt,
}

impl<'a> GenerationSources<'a> {
    pub(super) fn of(evidence: &'a PromotionEvidence) -> Result<Self, CogniGraphError> {
        let candidate_original = source_by_role(evidence, EvidenceRunRole::CandidateOriginal)?;
        let candidate_replay = source_by_role(evidence, EvidenceRunRole::CandidateReplay)?;
        let baseline_original = source_by_role(evidence, EvidenceRunRole::BaselineOriginal)?;
        let baseline_replay = source_by_role(evidence, EvidenceRunRole::BaselineReplay)?;
        let candidate_original_receipt = candidate_original
            .artifact_consumption
            .as_deref()
            .ok_or_else(|| {
                conflict("M26 candidate original has no verified consumption receipt")
            })?;
        let candidate_replay_receipt = candidate_replay
            .artifact_consumption
            .as_deref()
            .ok_or_else(|| conflict("M26 candidate replay has no verified consumption receipt"))?;
        Ok(Self {
            candidate_original,
            candidate_replay,
            candidate_original_receipt,
            candidate_replay_receipt,
            candidate_derivation: derivation_for(candidate_original)?,
            candidate_replay_derivation: derivation_for(candidate_replay)?,
            baseline_derivation: derivation_for(baseline_original)?,
            baseline_replay_derivation: derivation_for(baseline_replay)?,
        })
    }
}

/// What the record stage owns: the authority pinned for the build and the
/// request's identity.
pub(super) struct GenerationRecordInputs {
    pub(super) pinned: Arc<PinnedMaterializationAuthority>,
    pub(super) tenant: String,
    pub(super) incarnation: String,
    pub(super) target: PromotionTarget,
    pub(super) actor: GovernanceActor,
    pub(super) idempotency_key_hash: String,
    pub(super) request_digest: String,
    pub(super) created_at_ms: u64,
}

/// Project the derived graph, prove it reproduces both candidate receipts
/// and build the validated generation record.
pub(super) fn build_generation_record(
    inputs: &GenerationRecordInputs,
    derived: MaterializedGraphProjection,
) -> Result<SemanticRepairGenerationRecord, CogniGraphError> {
    let pinned = &*inputs.pinned;
    let (tenant, incarnation) = (inputs.tenant.as_str(), inputs.incarnation.as_str());
    let GenerationSources {
        candidate_original,
        candidate_replay,
        candidate_original_receipt,
        candidate_replay_receipt,
        candidate_derivation,
        candidate_replay_derivation,
        baseline_derivation,
        baseline_replay_derivation,
    } = GenerationSources::of(&pinned.evidence)?;
    let projection = MaterializedProjection::from_derived(derived)?;
    if projection.semantic_facts != candidate_derivation.facts
        || projection.semantic_facts != candidate_replay_derivation.facts
        || projection.semantic_facts_digest != candidate_derivation.facts_digest
        || projection.semantic_facts_digest != candidate_replay_derivation.facts_digest
        || baseline_derivation.facts != baseline_replay_derivation.facts
    {
        return Err(conflict(
            "M26 complete occurrence projection does not exactly reproduce both candidate receipts",
        ));
    }
    let impact = VerifiedSemanticRepairImpact::new(
        &projection.semantic_facts,
        &baseline_derivation.facts,
        &projection.projection_digest,
    )?;
    let plan = MaterializationPlan::current()?;
    let identity = json!({
        "tenant": tenant,
        "tenant_incarnation": incarnation,
        "target": inputs.target,
        "source_evidence_id": pinned.evidence.id,
        "source_evidence_digest": pinned.evidence.evidence_digest,
        "candidate_digest": pinned.evidence.candidate_digest,
        "semantic_repair_revision_digest": pinned.semantic.revision.semantic_repair_revision_digest,
        "semantic_repair_review_digest": pinned.semantic.review.semantic_repair_review_digest,
        "prepared_corpus_digest": candidate_derivation.corpus_semantic_digest,
        "derivation_material_digest": candidate_derivation.derivation_material_digest,
        "materialization_plan_digest": plan.plan_digest,
        "projection_digest": projection.projection_digest,
        "impact_digest": impact.impact_digest,
    });
    let id = generation_id(&identity)?;
    let mut record = SemanticRepairGenerationRecord {
        key: scoped_key(tenant, incarnation, "m26g", &id),
        schema_version: MATERIALIZATION_RECORD_SCHEMA_VERSION,
        digest_algorithm: DIGEST_ALGORITHM.into(),
        tenant: tenant.into(),
        tenant_incarnation: incarnation.into(),
        semantic_repair_generation_id: id,
        target: inputs.target.clone(),
        source_evidence_id: pinned.evidence.id.clone(),
        source_evidence_digest: pinned.evidence.evidence_digest.clone(),
        source_candidate_original_job_id: candidate_original.job_id.clone(),
        source_candidate_original_receipt_digest: candidate_original_receipt.receipt_digest.clone(),
        source_candidate_replay_job_id: candidate_replay.job_id.clone(),
        source_candidate_replay_receipt_digest: candidate_replay_receipt.receipt_digest.clone(),
        promotion_head_decision_id: pinned.head.applied_decision_id.clone(),
        promotion_head_projection_digest: pinned.head.projection_digest.clone(),
        candidate_digest: pinned.evidence.candidate_digest.clone(),
        semantic_repair_revision_id: pinned.semantic.revision.semantic_repair_revision_id.clone(),
        semantic_repair_revision_digest: pinned
            .semantic
            .revision
            .semantic_repair_revision_digest
            .clone(),
        semantic_repair_review_id: pinned.semantic.review.semantic_repair_review_id.clone(),
        semantic_repair_review_digest: pinned.semantic.review.semantic_repair_review_digest.clone(),
        prepared_corpus_digest: candidate_derivation.corpus_semantic_digest.clone(),
        derivation_plan_digest: candidate_derivation.derivation_plan_digest.clone(),
        derivation_material_digest: candidate_derivation.derivation_material_digest.clone(),
        materialization_plan: plan,
        projection,
        impact,
        created_at_ms: inputs.created_at_ms,
        created_by: inputs.actor.clone(),
        idempotency_key_hash: inputs.idempotency_key_hash.clone(),
        request_digest: inputs.request_digest.clone(),
        canonical_record_bytes: 0,
        semantic_repair_generation_digest: String::new(),
    };
    stabilize_generation_record_size(&mut record)?;
    validate_generation_against(&record, tenant, incarnation, pinned)?;
    Ok(record)
}
