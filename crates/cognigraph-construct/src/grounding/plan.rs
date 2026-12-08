//! Grounding state derived once and reused: a chunk folded and
//! negation-indexed once for every phrase checked against it, and a space
//! type's triggers, vetoes, gate surfaces and template expansions folded once
//! for every chunk grounded under it.

use std::cell::{OnceCell, RefCell};

use super::*;

/// A chunk's text folded to lower case once, with its clause-negation index
/// (per [`GroundingRevision`]) and sentence ranges built on first use. Check
/// any number of phrases, rules and gate variants against one of these.
pub struct PreparedText<'t> {
    text: &'t str,
    folded: String,
    negated: [OnceCell<Vec<bool>>; 4],
    sentences: OnceCell<Vec<(usize, usize)>>,
    boundaries: OnceCell<Option<Vec<bool>>>,
}

impl<'t> PreparedText<'t> {
    pub fn new(text: &'t str) -> Self {
        Self {
            text,
            folded: fold_text(text),
            negated: Default::default(),
            sentences: OnceCell::new(),
            boundaries: OnceCell::new(),
        }
    }

    /// The original text.
    pub fn text(&self) -> &'t str {
        self.text
    }

    /// The text folded to lower case (`str::to_lowercase`).
    pub fn folded(&self) -> &str {
        &self.folded
    }

    /// [`affirms_phrase`] against this text.
    pub fn affirms(&self, phrase: &str) -> bool {
        self.affirming_offset(
            &phrase.to_lowercase(),
            GroundingRevision::default(),
            &|_| true,
        )
        .is_some()
    }

    /// Byte offset in the folded text of the first occurrence of `phrase_cf`
    /// outside a negated clause that `accept` admits. The negation index is
    /// built only when the phrase occurs at all.
    fn affirming_offset(
        &self,
        phrase_cf: &str,
        revision: GroundingRevision,
        accept: &dyn Fn(usize) -> bool,
    ) -> Option<usize> {
        if phrase_cf.is_empty() || !self.folded.contains(phrase_cf) {
            return None;
        }
        affirming_offset_where_indexed(&self.folded, phrase_cf, self.negated_at(revision), accept)
    }

    fn negated_at(&self, revision: GroundingRevision) -> &[bool] {
        let slot = match revision {
            GroundingRevision::V1 => &self.negated[0],
            GroundingRevision::V2 => &self.negated[1],
            GroundingRevision::V3 => &self.negated[2],
            GroundingRevision::V4 => &self.negated[3],
        };
        slot.get_or_init(|| clause_negation_index(&self.folded, revision))
    }

    /// Whether a folded offset maps to a position in the original text
    /// (not inside one character's folded expansion).
    fn on_original_boundary(&self, cf_offset: usize) -> bool {
        self.boundaries
            .get_or_init(|| fold_boundaries(self.text))
            .as_ref()
            .is_none_or(|marks| marks.get(cf_offset).copied().unwrap_or(false))
    }

    fn sentence_ranges(&self) -> &[(usize, usize)] {
        self.sentences
            .get_or_init(|| sentence_ranges_cf(&self.folded))
    }
}

/// A space type and its vetoes compiled for grounding under one revision:
/// trigger phrases, veto phrases and gate surfaces folded, template triggers
/// expanded, once. [`GroundingPlan::ground`] gives what [`ground_chunk_with_revision`]
/// gives for the same inputs.
pub struct GroundingPlan<'c> {
    revision: GroundingRevision,
    rules: Vec<PlannedRule<'c>>,
}

struct PlannedRule<'c> {
    rule: &'c RelationRule,
    /// Folded, non-blank veto phrases for this rule's triple.
    vetoes: Vec<String>,
    /// Folded surfaces of each endpoint the sentence gate requires.
    required: Vec<Vec<String>>,
    triggers: Vec<PlannedTrigger<'c>>,
}

struct PlannedTrigger<'c> {
    /// The phrase as written in the rule; attribution is keyed by it.
    authored: &'c str,
    /// What may match, in order, as written and folded: the phrase itself, or
    /// every expansion of a template (source surfaces outer, target inner).
    candidates: Vec<(String, String)>,
    /// The template starts (ends) with a placeholder, so its match starts
    /// (ends) with an entity surface: under revision 4 that edge must be a
    /// word boundary.
    surface_at_start: bool,
    surface_at_end: bool,
}

/// Whether entity surfaces count only at word boundaries.
fn surfaces_word_bounded(revision: GroundingRevision) -> bool {
    revision == GroundingRevision::V4
}

fn is_placeholder_edge(phrase: &str, at_start: bool) -> bool {
    ["{source}", "{target}"].iter().any(|placeholder| {
        if at_start {
            phrase.starts_with(placeholder)
        } else {
            phrase.ends_with(placeholder)
        }
    })
}

impl<'c> GroundingPlan<'c> {
    pub fn new(revision: GroundingRevision, config: &'c SpaceType, vetoes: &[VetoRule]) -> Self {
        // Surfaces as written, by entity name; folded only for gated endpoints.
        // A blank surface would be found in every sentence, so it is skipped.
        let mut raw = HashMap::<&str, Vec<&str>>::new();
        for entity in &config.entities {
            raw.entry(entity.name.as_str()).or_default().extend(
                std::iter::once(entity.name.as_str())
                    .chain(entity.aliases.iter().map(String::as_str))
                    .filter(|surface| !surface.trim().is_empty()),
            );
        }
        let mut folded = HashMap::<&str, Vec<String>>::new();
        let mut folded_surfaces = |name: &'c str| -> Vec<String> {
            folded
                .entry(name)
                .or_insert_with(|| {
                    raw.get(name)
                        .into_iter()
                        .flatten()
                        .map(|surface| fold_surface(surface))
                        .collect()
                })
                .clone()
        };
        let rules = config
            .relation_rules
            .iter()
            .map(|rule| PlannedRule {
                rule,
                vetoes: vetoes
                    .iter()
                    .filter(|veto| {
                        veto.source == rule.source
                            && veto.relation == rule.relation
                            && veto.target == rule.target
                    })
                    .flat_map(folded_veto_phrases)
                    .collect(),
                required: rule
                    .require_in_sentence
                    .iter()
                    .map(|endpoint| match endpoint {
                        EndpointRef::Source => folded_surfaces(rule.source.as_str()),
                        EndpointRef::Target => folded_surfaces(rule.target.as_str()),
                    })
                    .collect(),
                triggers: rule
                    .when_any
                    .iter()
                    .map(|phrase| PlannedTrigger {
                        authored: phrase.as_str(),
                        surface_at_start: is_placeholder_edge(phrase, true),
                        surface_at_end: is_placeholder_edge(phrase, false),
                        // A whitespace-only phrase would match at the
                        // first space of every chunk, so it has no candidate.
                        candidates: if phrase.contains("{source}") || phrase.contains("{target}") {
                            template_expansions(phrase, rule, &raw)
                        } else {
                            vec![(phrase.clone(), phrase.to_lowercase())]
                        }
                        .into_iter()
                        .filter(|(_, folded)| !folded.trim().is_empty())
                        .collect(),
                    })
                    .collect(),
            })
            .collect();
        Self { revision, rules }
    }

    /// Ground every rule whose trigger is affirmed in `text`, unless a veto
    /// phrase for its triple is present; see [`ground_chunk`].
    pub fn ground(&self, chunk_id: &str, text: &PreparedText<'_>) -> Vec<GroundedFact> {
        self.ground_indexed(chunk_id, text)
            .into_iter()
            .map(|(_, fact)| fact)
            .collect()
    }

    /// [`Self::ground`] with each fact paired with the index of the rule
    /// that grounded it, so two rules on one triple stay apart.
    pub(crate) fn ground_indexed(
        &self,
        chunk_id: &str,
        text: &PreparedText<'_>,
    ) -> Vec<(usize, GroundedFact)> {
        let folded = text.folded();
        self.rules
            .iter()
            .enumerate()
            .filter_map(|(index, planned)| {
                if planned
                    .vetoes
                    .iter()
                    .any(|phrase| folded.contains(phrase.as_str()))
                {
                    return None;
                }
                // D1: sentence-scoped endpoint gate, checked per occurrence.
                let required: Vec<&[String]> = planned.required.iter().map(Vec::as_slice).collect();
                let cache = RefCell::new(HashMap::new());
                let word_bounded = surfaces_word_bounded(self.revision);
                let passes_gate = |cf_start: usize| {
                    required.is_empty()
                        || sentence_gate_accepts(
                            folded,
                            &required,
                            text.sentence_ranges(),
                            &cache,
                            cf_start,
                            word_bounded,
                        )
                };
                // D2: the first trigger, in authored order, with an affirmed
                // candidate; a template's candidates are its expansions.
                let (matched, span, authored) = planned.triggers.iter().find_map(|trigger| {
                    trigger.candidates.iter().find_map(|(matched, phrase_cf)| {
                        let accept = |cf_start: usize| {
                            let cf_end = cf_start + phrase_cf.len();
                            let bounded = !word_bounded
                                || ((!trigger.surface_at_start || starts_word(folded, cf_start))
                                    && (!trigger.surface_at_end || ends_word(folded, cf_end)));
                            // An occurrence must map back to the original
                            // text whole, under every revision.
                            bounded
                                && text.on_original_boundary(cf_start)
                                && text.on_original_boundary(cf_end)
                                && passes_gate(cf_start)
                        };
                        text.affirming_offset(phrase_cf, self.revision, &accept)
                            .map(|offset| {
                                (
                                    matched,
                                    (offset, offset + phrase_cf.len()),
                                    trigger.authored,
                                )
                            })
                    })
                })?;
                let rule = planned.rule;
                let attribution = rule.trigger_provenance.get(authored);
                let fact = GroundedFact {
                    fact: Fact {
                        source: rule.source.clone(),
                        relation: rule.relation.clone(),
                        target: rule.target.clone(),
                    },
                    trigger: matched.clone(),
                    chunk_id: chunk_id.to_string(),
                    trigger_span: (
                        map_cf_offset(text.text(), span.0),
                        map_cf_offset(text.text(), span.1),
                    ),
                    licensed_by_neuron: attribution.map(|a| a.neuron_id.clone()),
                    reviewed_by: attribution.and_then(|a| a.reviewed_by.clone()),
                };
                Some((index, fact))
            })
            .collect()
    }
}

/// A veto's phrases as grounding checks them: non-blank and folded. A chunk
/// whose folded text contains one is vetoed for the veto's triple.
pub(crate) fn folded_veto_phrases(veto: &VetoRule) -> impl Iterator<Item = String> + '_ {
    veto.when_any
        .iter()
        .filter(|phrase| !phrase.trim().is_empty())
        .map(|phrase| phrase.to_lowercase())
}

/// Entities with every surface (name and aliases) folded once, for finding
/// which of them a text mentions.
pub struct MentionMatcher<'e> {
    entities: Vec<(&'e EntityDef, Vec<String>)>,
    word_bounded: bool,
}

impl<'e> MentionMatcher<'e> {
    /// Substring matching, which governed materialization (materializer
    /// version 1) pins for its mention rows.
    pub fn substring(entities: &'e [EntityDef]) -> Self {
        Self {
            word_bounded: false,
            ..Self::new(entities)
        }
    }

    /// Live matching: a surface counts only at Unicode word boundaries.
    pub fn new(entities: &'e [EntityDef]) -> Self {
        Self {
            word_bounded: true,
            entities: entities
                .iter()
                .map(|entity| {
                    let surfaces = std::iter::once(&entity.name)
                        .chain(entity.aliases.iter())
                        .filter(|surface| !surface.trim().is_empty())
                        .map(|surface| fold_surface(surface))
                        .collect();
                    (entity, surfaces)
                })
                .collect(),
        }
    }

    /// The entities `text` names by name or alias, in definition order.
    pub fn mentioned(&self, text: &PreparedText<'_>) -> Vec<&'e EntityDef> {
        let folded = text.folded();
        self.entities
            .iter()
            .filter(|(_, surfaces)| {
                surfaces.iter().any(|surface| {
                    if self.word_bounded {
                        contains_word_bounded(folded, surface)
                    } else {
                        folded.contains(surface.as_str())
                    }
                })
            })
            .map(|(entity, _)| *entity)
            .collect()
    }
}
