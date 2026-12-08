//! Generation boundaries.

use super::*;

pub(super) fn ensure_actionable_capacity(decisions_scanned: usize) -> Result<(), CogniGraphError> {
    if decisions_scanned >= MAX_RECONCILE_DECISIONS {
        return Err(conflict(format!(
            "promotion target has reached its {MAX_RECONCILE_DECISIONS}-decision lifecycle limit; use a new target channel"
        )));
    }
    Ok(())
}
pub(super) fn ensure_non_actionable_capacity(
    non_actionable_scanned: usize,
) -> Result<(), CogniGraphError> {
    if non_actionable_scanned >= MAX_NON_ACTIONABLE_DECISIONS_PER_TARGET {
        return Err(conflict(format!(
            "promotion target has reached its {MAX_NON_ACTIONABLE_DECISIONS_PER_TARGET} non-actionable decision limit; use a new target channel"
        )));
    }
    Ok(())
}
/// A target holds at most `MAX_EVIDENCE_PER_TARGET` evidence bundles.
pub(super) fn ensure_evidence_capacity(existing: usize) -> Result<(), CogniGraphError> {
    if existing >= MAX_EVIDENCE_PER_TARGET {
        return Err(conflict(format!(
            "promotion target has reached its {MAX_EVIDENCE_PER_TARGET} evidence bundle limit; use a new target channel"
        )));
    }
    Ok(())
}
/// The authority generation of a promotion context or evidence bundle.
///
/// Generations are ordered by declaration, oldest first (`M18 < M19 < ... <
/// M23`): each later one adds authority to the ones before it. The wire
/// form is the variant name, as in `"M21"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AuthorityGeneration {
    M18,
    M19,
    M20,
    M21,
    M22,
    M23,
}
impl std::fmt::Display for AuthorityGeneration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, formatter)
    }
}
pub(super) fn context_generation(
    context: &PromotionContext,
) -> Result<AuthorityGeneration, CogniGraphError> {
    match context.schema_version {
        PROMOTION_CONTEXT_SCHEMA_VERSION => Ok(AuthorityGeneration::M18),
        M19_PROMOTION_CONTEXT_SCHEMA_VERSION => Ok(AuthorityGeneration::M19),
        M20_PROMOTION_CONTEXT_SCHEMA_VERSION => Ok(AuthorityGeneration::M20),
        M21_PROMOTION_CONTEXT_SCHEMA_VERSION => Ok(AuthorityGeneration::M21),
        M22_PROMOTION_CONTEXT_SCHEMA_VERSION => Ok(AuthorityGeneration::M22),
        M23_PROMOTION_CONTEXT_SCHEMA_VERSION => Ok(AuthorityGeneration::M23),
        version => Err(conflict(format!(
            "unsupported promotion context authority generation {version}"
        ))),
    }
}
pub(super) fn evidence_generation(
    evidence: &PromotionEvidence,
) -> Result<AuthorityGeneration, CogniGraphError> {
    match evidence.schema_version {
        PROMOTION_EVIDENCE_SCHEMA_VERSION => Ok(AuthorityGeneration::M18),
        M19_PROMOTION_EVIDENCE_SCHEMA_VERSION => Ok(AuthorityGeneration::M19),
        M20_PROMOTION_EVIDENCE_SCHEMA_VERSION => Ok(AuthorityGeneration::M20),
        M21_PROMOTION_EVIDENCE_SCHEMA_VERSION => Ok(AuthorityGeneration::M21),
        M22_PROMOTION_EVIDENCE_SCHEMA_VERSION => Ok(AuthorityGeneration::M22),
        M23_PROMOTION_EVIDENCE_SCHEMA_VERSION => Ok(AuthorityGeneration::M23),
        version => Err(conflict(format!(
            "unsupported promotion evidence authority generation {version}"
        ))),
    }
}
pub(super) fn ensure_fresh_target_boundary(
    candidate: AuthorityGeneration,
    predecessor: AuthorityGeneration,
) -> Result<(), CogniGraphError> {
    if candidate != predecessor {
        return Err(conflict(
            "promotion authority generations require separate target channels",
        ));
    }
    Ok(())
}
pub(super) fn ensure_target_evidence_generation(
    candidate: AuthorityGeneration,
    existing_generations: impl IntoIterator<Item = AuthorityGeneration>,
) -> Result<(), CogniGraphError> {
    if existing_generations
        .into_iter()
        .any(|generation| generation != candidate)
    {
        return Err(conflict(
            "M18 through M23 promotion evidence cannot share a target channel; use a fresh target",
        ));
    }
    Ok(())
}
pub(super) fn validate_evidence_generation_boundaries<'a>(
    evidence: impl IntoIterator<Item = &'a PromotionEvidence>,
) -> Result<(), CogniGraphError> {
    let mut generations = BTreeMap::<(String, String), AuthorityGeneration>::new();
    for record in evidence {
        let key = (
            record.target.space_type.clone(),
            record.target.channel.clone(),
        );
        let generation = evidence_generation(record)?;
        if let Some(existing) = generations.insert(key, generation)
            && existing != generation
        {
            return Err(conflict(
                "M18 through M23 promotion evidence share a target channel",
            ));
        }
    }
    Ok(())
}
pub(super) fn validate_authority_generation_order(
    governed_decisions: impl IntoIterator<Item = bool>,
) -> Result<(), CogniGraphError> {
    let mut signed_authority_seen = false;
    for governed in governed_decisions {
        if governed {
            signed_authority_seen = true;
        } else if signed_authority_seen {
            return Err(conflict(
                "legacy unsigned promotion decision follows signed governance authority",
            ));
        }
    }
    Ok(())
}
/// A rejection is final for its evidence bundle: once a bundle holds one,
/// no further decision may act on it, whoever signs it. Changed or repeated
/// evidence is registered again as a new bundle.
///
/// This is enforced only when a new decision is made. Chain validation of
/// stored history keeps accepting a rejection followed by a promotion of the
/// same bundle, so histories written before the rule still load.
pub(super) fn ensure_evidence_not_rejected(
    rejected_evidence_ids: &BTreeSet<String>,
    evidence_id: &str,
) -> Result<(), CogniGraphError> {
    if rejected_evidence_ids.contains(evidence_id) {
        return Err(conflict(format!(
            "promotion evidence {evidence_id} was rejected and a rejection is final; register new evidence to decide again"
        )));
    }
    Ok(())
}
/// Evidence older than the authority generation its signed policy pins is
/// refused.
pub(super) fn ensure_minimum_authority_generation(
    minimum: Option<AuthorityGeneration>,
    generation: AuthorityGeneration,
) -> Result<(), CogniGraphError> {
    if let Some(minimum) = minimum
        && generation < minimum
    {
        return Err(conflict(format!(
            "promotion evidence of authority generation {generation} is below the minimum {minimum} its signed policy pins; register evidence of generation {minimum} or later"
        )));
    }
    Ok(())
}
