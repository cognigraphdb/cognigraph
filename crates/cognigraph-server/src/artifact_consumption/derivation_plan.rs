//! Derivation plan.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CorpusGraphDerivationPlan {
    pub schema_version: u32,
    pub deriver_id: String,
    pub deriver_version: String,
    pub deriver_semantics_digest: String,
    pub derivation_abi_digest: String,
    pub corpus_retention_bytes: u64,
    pub candidate_retention_bytes: u64,
    pub graph_retention_bytes: u64,
    pub max_chunks: u64,
    pub max_chunk_text_bytes: u64,
    pub max_config_items: u64,
    pub max_grounding_work: u64,
    pub max_chunk_grounding_work: u64,
    pub max_derived_facts: u64,
    pub plan_digest: String,
}
impl CorpusGraphDerivationPlan {
    /// The pinned deriver version 1 plan.
    pub(super) fn supported_v1() -> Self {
        Self::pinned(M22_DERIVER_VERSION, M22_DERIVER_SEMANTICS)
    }

    /// The pinned deriver version 2 plan: a blank line also ends a negation
    /// clause. Same ABI and limits as version 1.
    pub(super) fn supported_v2() -> Self {
        Self::pinned(M22_DERIVER_V2_VERSION, M22_DERIVER_V2_SEMANTICS)
    }

    /// The pinned deriver version 3 plan: a contraction written with a
    /// typographic apostrophe, `neither`, and a word-local `non` prefix
    /// also negate. Same ABI and limits as versions 1 and 2.
    pub(super) fn supported_v3() -> Self {
        Self::pinned(M22_DERIVER_V3_VERSION, M22_DERIVER_V3_SEMANTICS)
    }

    /// The pinned deriver version 4 plan: version 3, and an entity surface
    /// counts only at word boundaries in the sentence gate and at the edges
    /// of a template trigger. Same ABI and limits as versions 1 to 3.
    pub(super) fn supported_v4() -> Self {
        Self::pinned(M22_DERIVER_V4_VERSION, M22_DERIVER_V4_SEMANTICS)
    }

    fn pinned(version: &str, semantics: &str) -> Self {
        let mut plan = Self {
            schema_version: M22_DERIVATION_PLAN_SCHEMA_VERSION,
            deriver_id: M22_DERIVER_ID.into(),
            deriver_version: version.into(),
            deriver_semantics_digest: digest_bytes(semantics.as_bytes()),
            derivation_abi_digest: digest_bytes(M22_DERIVATION_ABI.as_bytes()),
            corpus_retention_bytes: MAX_M22_CORPUS_ARTIFACT_BYTES,
            candidate_retention_bytes: MAX_M22_CANDIDATE_ARTIFACT_BYTES,
            graph_retention_bytes: MAX_GRAPH_ARTIFACT_BYTES,
            max_chunks: MAX_M22_CHUNKS as u64,
            max_chunk_text_bytes: MAX_M22_CHUNK_TEXT_BYTES as u64,
            max_config_items: MAX_M22_CONFIG_ITEMS as u64,
            max_grounding_work: MAX_M22_GROUNDING_WORK,
            max_chunk_grounding_work: MAX_M22_CHUNK_GROUNDING_WORK,
            max_derived_facts: MAX_GRAPH_FACTS as u64,
            plan_digest: String::new(),
        };
        plan.plan_digest = record_digest(&plan, "plan_digest")
            .expect("the pinned M22 derivation plan is canonical");
        plan
    }

    /// The grounding revision this plan pins. Call only on a validated plan.
    pub(crate) fn grounding_revision(&self) -> GroundingRevision {
        grounding_revision_for_deriver(&self.deriver_version)
            .expect("a validated derivation plan names a pinned deriver version")
    }

    pub(super) fn validate(&self) -> Result<(), CogniGraphError> {
        if self != &Self::supported_v1()
            && self != &Self::supported_v2()
            && self != &Self::supported_v3()
            && self != &Self::supported_v4()
        {
            return Err(validation(
                "M22 derivation plan does not match a pinned prepared-corpus grounder",
            ));
        }
        Ok(())
    }
}

/// The grounding revision a pinned deriver version names, for consumers that
/// reproduce a derivation from its receipt.
pub(crate) fn grounding_revision_for_deriver(
    deriver_version: &str,
) -> Result<GroundingRevision, CogniGraphError> {
    match deriver_version {
        M22_DERIVER_VERSION => Ok(GroundingRevision::V1),
        M22_DERIVER_V2_VERSION => Ok(GroundingRevision::V2),
        M22_DERIVER_V3_VERSION => Ok(GroundingRevision::V3),
        M22_DERIVER_V4_VERSION => Ok(GroundingRevision::V4),
        other => Err(validation(format!(
            "derivation names unpinned deriver version `{other}`"
        ))),
    }
}
