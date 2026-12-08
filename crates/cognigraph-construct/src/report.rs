//! Per-neuron ablation: what do accepted neurons add over the base
//! ontology? Redundant neurons are graduation candidates (success, not
//! waste — the research lifecycle's key insight).

use std::collections::{HashMap, HashSet};

use crate::grounding::{
    GroundingPlan, GroundingRevision, PreparedText, VetoRule, effective_config, effective_vetoes,
    folded_veto_phrases,
};
use crate::types::{Chunk, Fact, Neuron, NeuronKind, NeuronStatus, RelationRule, SpaceType};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AblationStatus {
    /// Grounded by the base ontology alone — any neuron targeting it is redundant.
    Base,
    /// Grounded only with the neuron set active.
    Recovered,
    /// Not grounded either way.
    Missing,
}

#[derive(Debug, Clone)]
pub struct AblationEntry {
    pub fact: Fact,
    pub status: AblationStatus,
    /// Neuron ids whose triples target this fact.
    pub attributed_to: Vec<String>,
}

/// Ground expected facts with base config vs base+accepted neurons
/// (including accepted blockers' vetoes on the neuron side).
pub fn ablation_report(
    space: &SpaceType,
    neurons: &[Neuron],
    chunks: &[Chunk],
    expected: &[Fact],
) -> Vec<AblationEntry> {
    let with_neurons = effective_config(space, neurons);
    let vetoes = effective_vetoes(neurons);
    let base_facts = ground_all(space, chunks, &[]);
    let full_facts = ground_all(&with_neurons, chunks, &vetoes);
    expected
        .iter()
        .map(|fact| {
            let status = if base_facts.contains(fact) {
                AblationStatus::Base
            } else if full_facts.contains(fact) {
                AblationStatus::Recovered
            } else {
                AblationStatus::Missing
            };
            let attributed_to = neurons
                .iter()
                .filter(|n| {
                    n.source == fact.source
                        && n.relation == fact.relation
                        && n.target == fact.target
                })
                .map(|n| n.id.clone())
                .collect();
            AblationEntry {
                fact: fact.clone(),
                status,
                attributed_to,
            }
        })
        .collect()
}

fn ground_all(config: &SpaceType, chunks: &[Chunk], vetoes: &[VetoRule]) -> Vec<Fact> {
    count_corpus_pass();
    let plan = GroundingPlan::new(GroundingRevision::default(), config, vetoes);
    chunks
        .iter()
        .flat_map(|chunk| plan.ground(&chunk.id, &PreparedText::new(&chunk.text)))
        .map(|g| g.fact)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockerStatus {
    /// The forbidden fact never grounded even without blockers.
    NeverFired,
    /// Grounded without blockers, suppressed with them — the blocker's delta.
    Suppressed,
    /// Still grounds with blockers active — the veto wording does not cover
    /// every evidencing chunk.
    StillViolated,
}

#[derive(Debug, Clone)]
pub struct BlockerEntry {
    pub fact: Fact,
    pub status: BlockerStatus,
    /// Blocker neuron ids targeting this triple.
    pub attributed_to: Vec<String>,
}

/// The restraint counterpart of `ablation_report`: for each forbidden fact,
/// does it ground without blockers vs with them? `Suppressed` entries are
/// the "prove the delta" artifact — pair with `ablation_report` over the
/// expected facts to show no recall was lost.
pub fn blocker_report(
    space: &SpaceType,
    neurons: &[Neuron],
    chunks: &[Chunk],
    forbidden: &[Fact],
) -> Vec<BlockerEntry> {
    let config = effective_config(space, neurons);
    let vetoes = effective_vetoes(neurons);
    let unblocked = ground_all(&config, chunks, &[]);
    let blocked = ground_all(&config, chunks, &vetoes);
    forbidden
        .iter()
        .map(|fact| {
            let status = match (unblocked.contains(fact), blocked.contains(fact)) {
                (false, _) => BlockerStatus::NeverFired,
                (true, false) => BlockerStatus::Suppressed,
                (true, true) => BlockerStatus::StillViolated,
            };
            let attributed_to = neurons
                .iter()
                .filter(|n| {
                    n.kind == NeuronKind::RelationBlocker
                        && n.source == fact.source
                        && n.relation == fact.relation
                        && n.target == fact.target
                })
                .map(|n| n.id.clone())
                .collect();
            BlockerEntry {
                fact: fact.clone(),
                status,
                attributed_to,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraduationReason {
    /// The base ontology alone grounds the fact — the research's original
    /// redundancy finding (graduation is success, not waste).
    CoveredByBase,
    /// Other accepted neurons ground the fact without this one; for a
    /// blocker, other accepted blockers keep its forbidden fact from
    /// grounding without it.
    CoveredByOthers,
    /// The blocker's forbidden fact does not ground even with every veto on
    /// its triple removed — the document set or ontology moved on.
    InertBlocker,
}

#[derive(Debug, Clone)]
pub struct GraduationCandidate {
    pub neuron_id: String,
    pub fact: Fact,
    pub reason: GraduationReason,
}

/// B6: leave-one-out graduation analysis over the ACCEPTED set. A
/// relation_hint is a candidate when its target fact still grounds with
/// the neuron removed. A relation_blocker is inert when its forbidden fact
/// fails to ground with every veto on that triple removed, and covered by
/// others when other blockers alone keep the fact from grounding; one that
/// alone holds the fact back is not a candidate. Alias and rank-hint neurons are
/// out of scope (no single groundable fact to attribute). The report only
/// FLAGS — retirement remains a human transition.
///
/// The corpus is grounded twice, however many neurons there are: once under
/// the base ontology, and once with every accepted neuron, recording which
/// triggers license each fact and which vetoes fire in each chunk. Each
/// neuron's question is answered from that record.
pub fn graduation_report(
    space: &SpaceType,
    neurons: &[Neuron],
    chunks: &[Chunk],
) -> Vec<GraduationCandidate> {
    let accepted: Vec<Neuron> = neurons
        .iter()
        .filter(|n| n.status == NeuronStatus::Accepted)
        .cloned()
        .collect();
    let base_facts: HashSet<Fact> = ground_all(space, chunks, &[]).into_iter().collect();
    let licenses = Licenses::ground(space, &accepted, chunks);

    let mut candidates = Vec::new();
    for (position, neuron) in accepted.iter().enumerate() {
        let fact = Fact {
            source: neuron.source.clone(),
            relation: neuron.relation.clone(),
            target: neuron.target.clone(),
        };
        let reason = match neuron.kind {
            NeuronKind::RelationHint if licenses.grounds_without_hint(&fact, position) => {
                if base_facts.contains(&fact) {
                    GraduationReason::CoveredByBase
                } else {
                    GraduationReason::CoveredByOthers
                }
            }
            // Another blocker on the same triple may be what holds the fact
            // back: inertness is judged with all of them removed, so
            // retiring every inert blocker is safe.
            NeuronKind::RelationBlocker if !licenses.grounds_without_veto(&fact, position) => {
                if licenses.licensed(&fact) {
                    GraduationReason::CoveredByOthers
                } else {
                    GraduationReason::InertBlocker
                }
            }
            _ => continue,
        };
        candidates.push(GraduationCandidate {
            neuron_id: neuron.id.clone(),
            fact,
            reason,
        });
    }
    candidates
}

/// What one grounding pass with every accepted neuron found, per chunk:
/// which triggers fired for which fact, and which blockers' vetoes fired.
/// Accepted neurons are named by their position in the accepted list.
struct Licenses {
    /// For each single-trigger rule: its fact, whether the ontology authored
    /// the trigger, and the hints that add it.
    triggers: Vec<TriggerOwners>,
    /// Accepted blockers by position, with the fact each vetoes.
    vetoes: Vec<(usize, Fact)>,
    chunks: Vec<ChunkLicenses>,
}

struct TriggerOwners {
    fact: Fact,
    authored: bool,
    hints: Vec<usize>,
}

struct ChunkLicenses {
    /// Fired single-trigger rules, by fact.
    fired: HashMap<Fact, Vec<usize>>,
    /// Indexes into `Licenses::vetoes` whose phrase the chunk contains.
    vetoed: Vec<usize>,
}

impl Licenses {
    fn ground(space: &SpaceType, accepted: &[Neuron], chunks: &[Chunk]) -> Self {
        count_corpus_pass();
        let config = effective_config(space, accepted);
        // `effective_config` adds a hint's triggers to the first rule on its
        // triple, or creates that rule.
        let mut first_rule = HashMap::new();
        for (index, rule) in config.relation_rules.iter().enumerate() {
            first_rule.entry(triple_of(rule)).or_insert(index);
        }
        // One rule per trigger, so a pass shows every trigger that fires;
        // a rule grounds when any of its triggers does.
        let mut split = config.clone();
        split.relation_rules.clear();
        let mut triggers = Vec::new();
        for (index, rule) in config.relation_rules.iter().enumerate() {
            let fact = triple_of(rule);
            for trigger in &rule.when_any {
                let authored = space
                    .relation_rules
                    .get(index)
                    .is_some_and(|authored| authored.when_any.contains(trigger));
                let hints = accepted
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| {
                        n.kind == NeuronKind::RelationHint
                            && first_rule.get(&neuron_fact(n)) == Some(&index)
                            && n.triggers.contains(trigger)
                    })
                    .map(|(position, _)| position)
                    .collect();
                split.relation_rules.push(RelationRule {
                    when_any: vec![trigger.clone()],
                    trigger_provenance: Default::default(),
                    ..rule.clone()
                });
                triggers.push(TriggerOwners {
                    fact: fact.clone(),
                    authored,
                    hints,
                });
            }
        }
        let blockers: Vec<(usize, VetoRule)> = accepted
            .iter()
            .enumerate()
            .filter(|(_, n)| n.kind == NeuronKind::RelationBlocker)
            .map(|(position, n)| {
                (
                    position,
                    effective_vetoes(std::slice::from_ref(n)).remove(0),
                )
            })
            .collect();
        let veto_phrases: Vec<Vec<String>> = blockers
            .iter()
            .map(|(_, veto)| folded_veto_phrases(veto).collect())
            .collect();
        let plan = GroundingPlan::new(GroundingRevision::default(), &split, &[]);
        let chunks = chunks
            .iter()
            .map(|chunk| {
                let text = PreparedText::new(&chunk.text);
                let mut fired: HashMap<Fact, Vec<usize>> = HashMap::new();
                for (index, _) in plan.ground_indexed(&chunk.id, &text) {
                    fired
                        .entry(triggers[index].fact.clone())
                        .or_default()
                        .push(index);
                }
                let vetoed = veto_phrases
                    .iter()
                    .enumerate()
                    .filter(|(_, phrases)| {
                        phrases
                            .iter()
                            .any(|phrase| text.folded().contains(phrase.as_str()))
                    })
                    .map(|(index, _)| index)
                    .collect();
                ChunkLicenses { fired, vetoed }
            })
            .collect();
        let vetoes = blockers
            .into_iter()
            .map(|(position, veto)| {
                let fact = Fact {
                    source: veto.source,
                    relation: veto.relation,
                    target: veto.target,
                };
                (position, fact)
            })
            .collect();
        Self {
            triggers,
            vetoes,
            chunks,
        }
    }

    /// Whether `fact` grounds with the hint at `position` removed and every
    /// accepted veto on.
    fn grounds_without_hint(&self, fact: &Fact, position: usize) -> bool {
        self.chunks.iter().any(|chunk| {
            !self.vetoed(chunk, fact, None)
                && chunk.fired.get(fact).is_some_and(|fired| {
                    fired.iter().any(|&index| {
                        let owners = &self.triggers[index];
                        owners.authored || owners.hints.iter().any(|&hint| hint != position)
                    })
                })
        })
    }

    /// Whether `fact` grounds with every accepted neuron and every veto but
    /// that of the blocker at `position`.
    fn grounds_without_veto(&self, fact: &Fact, position: usize) -> bool {
        self.chunks.iter().any(|chunk| {
            chunk.fired.contains_key(fact) && !self.vetoed(chunk, fact, Some(position))
        })
    }

    /// Whether `fact` grounds with every accepted neuron and no veto.
    fn licensed(&self, fact: &Fact) -> bool {
        self.chunks
            .iter()
            .any(|chunk| chunk.fired.contains_key(fact))
    }

    fn vetoed(&self, chunk: &ChunkLicenses, fact: &Fact, except: Option<usize>) -> bool {
        chunk.vetoed.iter().any(|&index| {
            let (position, vetoed) = &self.vetoes[index];
            vetoed == fact && Some(*position) != except
        })
    }
}

fn triple_of(rule: &RelationRule) -> Fact {
    Fact {
        source: rule.source.clone(),
        relation: rule.relation.clone(),
        target: rule.target.clone(),
    }
}

fn neuron_fact(neuron: &Neuron) -> Fact {
    Fact {
        source: neuron.source.clone(),
        relation: neuron.relation.clone(),
        target: neuron.target.clone(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathwayKind {
    BaseRule,
    Neuron,
}

/// A grounding pathway whose triggers no longer fire anywhere in the
/// corpus — the "failed neural path" of the self-healing loop (B7).
/// Distinct from graduation: a graduated neuron's fact is covered
/// elsewhere; a degraded pathway's capability is LOST unless rewired.
#[derive(Debug, Clone)]
pub struct DegradedPathway {
    /// Neuron id, or `rule:<index>` for base ontology rules.
    pub id: String,
    pub kind: PathwayKind,
    pub fact: Fact,
    /// Every trigger of the pathway (all are dead by definition).
    pub dead_triggers: Vec<String>,
}

/// B7 detection: pathways that no longer ground their fact in ANY chunk.
/// Checked per source — a base rule and a neuron on the same triple
/// degrade independently (each is its own path to the fact).
///
/// A pathway is grounded alone, through the same plan as ingest: templated
/// triggers expand against the endpoints' surfaces (accepted aliases
/// included), and the rule's sentence gate applies, inherited by the hints
/// that extend it. Blockers are not applied: a vetoed occurrence is a
/// deliberate suppression, not a lost trigger.
pub fn degradation_report(
    space: &SpaceType,
    neurons: &[Neuron],
    chunks: &[Chunk],
) -> Vec<DegradedPathway> {
    let config = effective_config(space, neurons);
    // Each chunk is folded and negation-indexed once, for every pathway.
    let prepared: Vec<PreparedText> = chunks.iter().map(|c| PreparedText::new(&c.text)).collect();
    let mut alone = SpaceType {
        relation_rules: Vec::new(),
        ..config.clone()
    };
    let mut grounds = |rule: &RelationRule, triggers: &[String]| {
        alone.relation_rules = vec![RelationRule {
            when_any: triggers.to_vec(),
            trigger_provenance: Default::default(),
            ..rule.clone()
        }];
        let plan = GroundingPlan::new(GroundingRevision::default(), &alone, &[]);
        chunks
            .iter()
            .zip(&prepared)
            .any(|(chunk, text)| !plan.ground(&chunk.id, text).is_empty())
    };
    let mut degraded = Vec::new();
    for (index, rule) in space.relation_rules.iter().enumerate() {
        // The effective rule at the same index carries the same gate.
        if !rule.when_any.is_empty() && !grounds(&config.relation_rules[index], &rule.when_any) {
            degraded.push(DegradedPathway {
                id: format!("rule:{index}"),
                kind: PathwayKind::BaseRule,
                fact: triple_of(rule),
                dead_triggers: rule.when_any.clone(),
            });
        }
    }
    for neuron in neurons {
        if neuron.status != NeuronStatus::Accepted
            || neuron.kind != NeuronKind::RelationHint
            || neuron.triggers.is_empty()
        {
            continue;
        }
        let fact = neuron_fact(neuron);
        // An accepted hint extends the first rule on its triple, or creates
        // one: either way the effective config has it.
        let rule = config
            .relation_rules
            .iter()
            .find(|rule| triple_of(rule) == fact)
            .cloned()
            .unwrap_or_else(|| RelationRule {
                source: fact.source.clone(),
                relation: fact.relation.clone(),
                target: fact.target.clone(),
                when_any: Vec::new(),
                require_in_sentence: Vec::new(),
                trigger_provenance: Default::default(),
            });
        if !grounds(&rule, &neuron.triggers) {
            degraded.push(DegradedPathway {
                id: neuron.id.clone(),
                kind: PathwayKind::Neuron,
                fact,
                dead_triggers: neuron.triggers.clone(),
            });
        }
    }
    degraded
}

#[cfg(test)]
thread_local! {
    /// Whole-corpus grounding passes on this thread, for tests to count.
    static CORPUS_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn count_corpus_pass() {
    #[cfg(test)]
    CORPUS_PASSES.with(|passes| passes.set(passes.get() + 1));
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "degradation_tests.rs"]
mod degradation_tests;
