//! Evidence grounding: negation-aware trigger matching (the Case Bravo
//! lesson: a trigger inside a negated clause must not ground).

use std::collections::{HashMap, HashSet};

use crate::types::{
    EndpointRef, EntityDef, Fact, Neuron, NeuronKind, NeuronStatus, RelationRule, SpaceType,
    TriggerProvenance,
};

/// Which clause boundaries limit a negation cue. Governed derivation plans
/// name it by deriver version, so each revision's behaviour is frozen once
/// released; live construction uses the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GroundingRevision {
    /// Deriver version 1: a negation cue reaches until the next `.`, `;`,
    /// `!`, `?`, `,` or `:`, across any line breaks.
    V1,
    /// Deriver version 2: a blank line (two line breaks with only whitespace
    /// between them) also ends the clause, so a negated heading does not
    /// suppress the next paragraph. A single line break does not: hard-wrapped
    /// prose keeps its negation on the next line.
    V2,
    /// Deriver version 3: version 2, and a contraction written with a
    /// typographic apostrophe (U+2019 or U+02BC) is a cue like `n't`,
    /// `neither` is a cue, and `non` negates the word it prefixes
    /// (`non-exclusive`, `nonexclusive`) without negating the rest of the
    /// clause.
    V3,
    /// Deriver version 4: version 3, and an entity surface counts in the
    /// sentence gate, or as a template placeholder at the edge of its match,
    /// only at Unicode word boundaries: `AC` does not match inside
    /// `accountant`, nor `Acme` inside `Megacme`.
    #[default]
    V4,
}

/// True if `phrase` appears in `text` at least once without a preceding
/// negation cue in the same clause. Casefold substring match; the lookback
/// is bounded to the occurrence's own clause, so an earlier negated clause
/// does not suppress a later affirmative one.
pub fn affirms_phrase(text: &str, phrase: &str) -> bool {
    PreparedText::new(text).affirms(phrase)
}

pub(crate) fn sentence_bounds(text: &str, offset: usize) -> (usize, usize) {
    let at = offset.min(text.len());
    let start = text[..at]
        .char_indices()
        .rev()
        .find(|(i, c)| is_sentence_boundary(text, *i, *c))
        .map_or(0, |(i, _)| i + 1);
    let end = text[at..]
        .char_indices()
        .map(|(i, c)| (at + i, c))
        .find(|(i, c)| is_sentence_boundary(text, *i, *c))
        .map_or(text.len(), |(i, _)| i + 1);
    (start, end)
}

/// Apply accepted neurons to a space type: alias neurons append aliases,
/// relation-hint neurons append trigger phrases to matching rules (or add
/// the rule when the ontology has none for that triple). Additive and
/// order-independent: neurons are applied in id order, so when two accepted
/// hints add the same trigger the one with the lower id is credited, however
/// the list is ordered. A hint is credited only with triggers it adds; one
/// the rule already had keeps its author.
pub fn effective_config(space: &SpaceType, neurons: &[Neuron]) -> SpaceType {
    let mut config = space.clone();
    let mut entity_by_name = HashMap::new();
    for (index, entity) in config.entities.iter().enumerate() {
        entity_by_name.entry(entity.name.clone()).or_insert(index);
    }
    let mut entity_aliases = config
        .entities
        .iter()
        .map(|entity| entity.aliases.iter().cloned().collect::<HashSet<_>>())
        .collect::<Vec<_>>();
    let mut rule_by_triple = HashMap::new();
    for (index, rule) in config.relation_rules.iter().enumerate() {
        rule_by_triple
            .entry((
                rule.source.clone(),
                rule.relation.clone(),
                rule.target.clone(),
            ))
            .or_insert(index);
    }
    let mut rule_triggers = config
        .relation_rules
        .iter()
        .map(|rule| rule.when_any.iter().cloned().collect::<HashSet<_>>())
        .collect::<Vec<_>>();
    let mut ordered: Vec<&Neuron> = neurons.iter().collect();
    ordered.sort_by(|left, right| left.id.cmp(&right.id));
    for neuron in ordered {
        if neuron.status != NeuronStatus::Accepted {
            continue;
        }
        match neuron.kind {
            NeuronKind::Alias => {
                if let Some(&index) = entity_by_name.get(&neuron.entity) {
                    let entity = &mut config.entities[index];
                    for alias in &neuron.aliases {
                        if entity_aliases[index].insert(alias.clone()) {
                            entity.aliases.push(alias.clone());
                        }
                    }
                }
            }
            NeuronKind::RelationHint => {
                let triple = (
                    neuron.source.clone(),
                    neuron.relation.clone(),
                    neuron.target.clone(),
                );
                // Attribution is stamped PER TRIGGER, because a hint may extend
                // an authored rule: after this, one rule's `when_any` can mix
                // author-written triggers with neuron-added ones, and only the
                // trigger that actually matches licenses the fact.
                let provenance = TriggerProvenance {
                    neuron_id: neuron.id.clone(),
                    reviewed_by: neuron.reviewed_by.clone(),
                };
                match rule_by_triple.get(&triple).copied() {
                    Some(index) => {
                        let rule = &mut config.relation_rules[index];
                        for trigger in &neuron.triggers {
                            // Only a trigger this hint adds is credited to
                            // it. One the rule already has stays with whoever
                            // added it: the author (no entry) or an earlier
                            // hint.
                            if rule_triggers[index].insert(trigger.clone()) {
                                rule.when_any.push(trigger.clone());
                                rule.trigger_provenance
                                    .insert(trigger.clone(), provenance.clone());
                            }
                        }
                    }
                    None => {
                        let index = config.relation_rules.len();
                        config.relation_rules.push(RelationRule {
                            source: neuron.source.clone(),
                            relation: neuron.relation.clone(),
                            target: neuron.target.clone(),
                            when_any: neuron.triggers.clone(),
                            // A hint that CREATES a rule carries no gate; gates
                            // are authored ontology config (a hint extending an
                            // existing rule inherits that rule's gate).
                            require_in_sentence: Vec::new(),
                            trigger_provenance: neuron
                                .triggers
                                .iter()
                                .map(|trigger| (trigger.clone(), provenance.clone()))
                                .collect(),
                        });
                        rule_triggers.push(neuron.triggers.iter().cloned().collect());
                        rule_by_triple.insert(triple, index);
                    }
                }
            }
            // Rank hints reweight retrieval-trace ranking only (see
            // `rank::rank_boosts`); by design they cannot touch what gets
            // constructed. Blockers veto at grounding time (see
            // `effective_vetoes`); neither may alter the space type.
            NeuronKind::RelationRankHint | NeuronKind::RelationBlocker => {}
        }
    }
    config
}

/// An extraction-time veto for one triple: grounding is suppressed for any
/// chunk where a veto phrase is present.
#[derive(Debug, Clone, PartialEq)]
pub struct VetoRule {
    pub source: String,
    pub relation: String,
    pub target: String,
    pub when_any: Vec<String>,
}

/// Vetoes from ACCEPTED `relation_blocker` neurons — the same governance
/// boundary as every other neuron kind: proposed blockers are inert.
pub fn effective_vetoes(neurons: &[Neuron]) -> Vec<VetoRule> {
    neurons
        .iter()
        .filter(|n| n.kind == NeuronKind::RelationBlocker && n.status == NeuronStatus::Accepted)
        .map(|n| VetoRule {
            source: n.source.clone(),
            relation: n.relation.clone(),
            target: n.target.clone(),
            when_any: n.triggers.clone(),
        })
        .collect()
}

/// Entities (canonical names) mentioned in a chunk, via name or alias.
pub fn mentions<'a>(text: &str, entities: &'a [EntityDef]) -> Vec<&'a EntityDef> {
    MentionMatcher::new(entities).mentioned(&PreparedText::new(text))
}

/// A grounded fact with its licensing evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct GroundedFact {
    pub fact: Fact,
    pub trigger: String,
    pub chunk_id: String,
    /// The neuron whose accepted trigger licensed this fact, and the actor who
    /// accepted it. BOTH are `None` for a fact licensed by an authored base-
    /// ontology trigger — that is the common case, and it means "the ontology
    /// author wrote this rule", not "nobody approved it".
    pub licensed_by_neuron: Option<String>,
    pub reviewed_by: Option<String>,
    /// Byte range in the ORIGINAL chunk text where the affirmed trigger
    /// occurrence sits — "look, right here", not "trust me". When the
    /// first occurrence is negated and a later one grounds, the span
    /// points at the later, licensing occurrence.
    pub trigger_span: (usize, usize),
}

/// Ground every configured rule whose trigger is affirmed in the chunk,
/// unless an accepted veto phrase for the same triple is present:
/// `(any trigger affirmed) AND NOT (any veto phrase present)`. Both sides
/// are commutative, so the config stays order-independent — a veto beats
/// a hint beats a base rule, unconditionally. Veto matching is plain
/// casefold presence, deliberately NOT negation-aware: an over-eager veto
/// costs recall on one chunk (the fact can ground elsewhere); an over-timid
/// one costs restraint, the asymmetrically expensive failure.
pub fn ground_chunk(
    chunk_id: &str,
    text: &str,
    config: &SpaceType,
    vetoes: &[VetoRule],
) -> Vec<GroundedFact> {
    ground_chunk_with_revision(GroundingRevision::default(), chunk_id, text, config, vetoes)
}

/// [`ground_chunk`] under a named [`GroundingRevision`], for callers that
/// must reproduce a pinned derivation.
pub fn ground_chunk_with_revision(
    revision: GroundingRevision,
    chunk_id: &str,
    text: &str,
    config: &SpaceType,
    vetoes: &[VetoRule],
) -> Vec<GroundedFact> {
    GroundingPlan::new(revision, config, vetoes).ground(chunk_id, &PreparedText::new(text))
}

/// The offset in `text` of a byte offset in its folded form (an offset
/// inside one character's expansion resolves to that character's start).
pub(crate) fn original_offset(text: &str, cf_offset: usize) -> usize {
    map_cf_offset(text, cf_offset)
}

/// A chunk's text folded to lower case for matching.
pub(crate) fn fold_text(text: &str) -> String {
    #[cfg(test)]
    cost::TEXT_FOLDS.with(|n| n.set(n.get() + 1));
    text.to_lowercase()
}

/// An entity name or alias folded to lower case for matching.
pub(crate) fn fold_surface(surface: &str) -> String {
    #[cfg(test)]
    cost::SURFACE_FOLDS.with(|n| n.set(n.get() + 1));
    surface.to_lowercase()
}

/// Per-thread counts of the folding and indexing work grounding does.
#[cfg(test)]
pub(crate) mod cost {
    use std::cell::Cell;

    thread_local! {
        pub(crate) static TEXT_FOLDS: Cell<usize> = const { Cell::new(0) };
        pub(crate) static SURFACE_FOLDS: Cell<usize> = const { Cell::new(0) };
        pub(crate) static NEGATION_INDEXES: Cell<usize> = const { Cell::new(0) };
    }

    #[derive(Debug, Clone, Copy)]
    pub(crate) struct Spent {
        pub(crate) text_folds: usize,
        pub(crate) surface_folds: usize,
        pub(crate) negation_indexes: usize,
    }

    pub(crate) fn reset() {
        for counter in [&TEXT_FOLDS, &SURFACE_FOLDS, &NEGATION_INDEXES] {
            counter.with(|n| n.set(0));
        }
    }

    pub(crate) fn read() -> Spent {
        Spent {
            text_folds: TEXT_FOLDS.with(Cell::get),
            surface_folds: SURFACE_FOLDS.with(Cell::get),
            negation_indexes: NEGATION_INDEXES.with(Cell::get),
        }
    }
}

mod negation;
mod plan;
mod semantics;
mod sentences;
mod triggers;
use negation::*;
pub(crate) use plan::folded_veto_phrases;
pub use plan::{GroundingPlan, MentionMatcher, PreparedText};
pub use semantics::{SEMANTICS_REV, relation_semantics_signals};
use sentences::*;
pub(crate) use triggers::contains_word_bounded;
use triggers::*;

#[cfg(test)]
#[path = "grounding_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "grounding_revision_tests.rs"]
mod revision_tests;

#[cfg(test)]
#[path = "grounding_cost_tests.rs"]
mod cost_tests;

#[cfg(test)]
#[path = "grounding_plan_tests.rs"]
mod plan_tests;

#[cfg(test)]
#[path = "grounding_negation_forms_tests.rs"]
mod negation_forms_tests;

#[cfg(test)]
#[path = "grounding_blank_surfaces_tests.rs"]
mod blank_surfaces_tests;

#[cfg(test)]
#[path = "grounding_word_boundaries_tests.rs"]
mod word_boundaries_tests;
