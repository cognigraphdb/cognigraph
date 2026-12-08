//! The graduation report grounds the corpus a fixed number of times. These
//! tests hold it to the leave-one-out definition: for every accepted hint or
//! blocker, ground the corpus with that neuron removed. The definition is
//! written out here as the oracle and compared over generated neuron sets
//! that mix shared triggers, hints extending or creating rules, gated and
//! duplicate authored rules, template triggers, aliases and blockers.

use std::collections::HashSet;

use cognigraph_construct::*;
use serde_json::json;

fn space() -> SpaceType {
    serde_json::from_value(json!({
        "id": "supply",
        "entities": [
            {"name": "Acme", "type": "company", "aliases": []},
            {"name": "DataCloud", "type": "product", "aliases": []},
            {"name": "Beta", "type": "company", "aliases": ["Beta Ltd"]},
        ],
        "relation_rules": [
            {"source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
             "when_any": ["supplies"]},
            {"source": "Beta", "relation": "BUYS", "target": "DataCloud",
             "when_any": ["buys", "purchases"], "require_in_sentence": ["source"]},
            {"source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
             "when_any": ["ships"]},
            {"source": "Acme", "relation": "FEEDS", "target": "Beta",
             "when_any": ["{source} feeds"]},
        ],
    }))
    .unwrap()
}

fn chunks() -> Vec<Chunk> {
    [
        "Acme supplies DataCloud. A recall notice followed.",
        "Acme does not supply DataCloud, and it never delivers it.",
        "ACME Corp delivers DataCloud every week.",
        "Beta purchases DataCloud. Acme provides it.",
        "DataCloud is On Sale. Beta Ltd buys it.",
        "Acme feeds Beta weekly; an audit notice was filed.",
        "Acme ships DataCloud. AUDIT NOTICE PENDING.",
        "Beta acquires DataCloud from Acme.",
        "There was no recall notice. Acme provides DataCloud.",
        "Acme Corp feeds Beta and supplies DataCloud weekly.",
    ]
    .into_iter()
    .enumerate()
    .map(|(index, text)| Chunk {
        id: format!("c{index}"),
        title: String::new(),
        text: text.into(),
    })
    .collect()
}

/// A deterministic generator, so a failure names a reproducible case.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % below as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.next(items.len())]
    }

    fn some(&mut self, items: &[&str]) -> Vec<String> {
        let count = 1 + self.next(3);
        (0..count).map(|_| self.pick(items).to_string()).collect()
    }
}

const TRIPLES: [(&str, &str, &str); 5] = [
    ("Acme", "SUPPLIES", "DataCloud"),
    ("Beta", "BUYS", "DataCloud"),
    ("Acme", "FEEDS", "Beta"),
    ("Beta", "ACQUIRES", "DataCloud"),
    ("Acme", "PROVIDES", "Beta"),
];
const TRIGGERS: [&str; 10] = [
    "supplies",
    "delivers",
    "provides",
    "ships",
    "buys",
    "purchases",
    "acquires",
    "{source} feeds",
    "feeds",
    "supply",
];
const VETOES: [&str; 5] = [
    "recall notice",
    "audit notice",
    "weekly",
    "on sale",
    "pending",
];
const ALIASES: [&str; 3] = ["ACME Corp", "Acme Corp", "DC"];

fn neurons(random: &mut Lcg) -> Vec<Neuron> {
    let count = random.next(9);
    (0..count)
        .map(|index| {
            let (source, relation, target) = TRIPLES[random.next(TRIPLES.len())];
            let kind = match random.next(10) {
                0..=4 => NeuronKind::RelationHint,
                5..=7 => NeuronKind::RelationBlocker,
                8 => NeuronKind::Alias,
                _ => NeuronKind::RelationRankHint,
            };
            let status = if random.next(6) == 0 {
                NeuronStatus::Proposed
            } else {
                NeuronStatus::Accepted
            };
            let triggers = match kind {
                NeuronKind::RelationBlocker => random.some(&VETOES),
                _ => random.some(&TRIGGERS),
            };
            Neuron {
                // Ids out of order, so the lowest-id credit rule is exercised.
                id: format!("n{}", (index * 7 + random.next(5)) % 23),
                kind,
                status,
                source: source.into(),
                relation: relation.into(),
                target: target.into(),
                entity: random.pick(&["Acme", "DataCloud"]).into(),
                aliases: random.some(&ALIASES),
                triggers,
                evidence: vec!["synthetic".into()],
                ..Neuron::default()
            }
        })
        .collect()
}

fn ground_all(config: &SpaceType, chunks: &[Chunk], vetoes: &[VetoRule]) -> HashSet<Fact> {
    let plan = GroundingPlan::new(GroundingRevision::default(), config, vetoes);
    chunks
        .iter()
        .flat_map(|chunk| plan.ground(&chunk.id, &PreparedText::new(&chunk.text)))
        .map(|grounded| grounded.fact)
        .collect()
}

/// The definition: ground once per accepted hint or blocker, without it.
fn leave_one_out(space: &SpaceType, neurons: &[Neuron], chunks: &[Chunk]) -> Vec<String> {
    let accepted: Vec<&Neuron> = neurons
        .iter()
        .filter(|n| n.status == NeuronStatus::Accepted)
        .collect();
    let base = ground_all(space, chunks, &[]);
    let mut found = Vec::new();
    for (position, neuron) in accepted.iter().enumerate() {
        let fact = Fact {
            source: neuron.source.clone(),
            relation: neuron.relation.clone(),
            target: neuron.target.clone(),
        };
        let others: Vec<Neuron> = accepted
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != position)
            .map(|(_, n)| (*n).clone())
            .collect();
        let config = effective_config(space, &others);
        let vetoes = effective_vetoes(&others);
        let without = ground_all(&config, chunks, &vetoes);
        let reason = match neuron.kind {
            NeuronKind::RelationHint if without.contains(&fact) => {
                if base.contains(&fact) {
                    GraduationReason::CoveredByBase
                } else {
                    GraduationReason::CoveredByOthers
                }
            }
            NeuronKind::RelationBlocker if !without.contains(&fact) => {
                let unblocked: Vec<VetoRule> = vetoes
                    .into_iter()
                    .filter(|veto| {
                        (&veto.source, &veto.relation, &veto.target)
                            != (&fact.source, &fact.relation, &fact.target)
                    })
                    .collect();
                if ground_all(&config, chunks, &unblocked).contains(&fact) {
                    GraduationReason::CoveredByOthers
                } else {
                    GraduationReason::InertBlocker
                }
            }
            _ => continue,
        };
        found.push(format!("{position}:{}:{fact:?}:{reason:?}", neuron.id));
    }
    found
}

fn report(space: &SpaceType, neurons: &[Neuron], chunks: &[Chunk]) -> Vec<String> {
    let positions: Vec<&Neuron> = neurons
        .iter()
        .filter(|n| n.status == NeuronStatus::Accepted)
        .collect();
    graduation_report(space, neurons, chunks)
        .into_iter()
        .map(|candidate| {
            // Candidates come in accepted order; neuron ids may repeat.
            let position = positions
                .iter()
                .position(|n| n.id == candidate.neuron_id)
                .unwrap();
            format!(
                "{position}:{}:{:?}:{:?}",
                candidate.neuron_id, candidate.fact, candidate.reason
            )
        })
        .collect()
}

#[test]
fn the_report_matches_leave_one_out_grounding() {
    let space = space();
    let chunks = chunks();
    let mut random = Lcg(0x5eed);
    let mut reported = 0;
    for case in 0..600 {
        let mut neurons = neurons(&mut random);
        // Neuron ids are unique in a store; keep the first of each.
        let mut seen = HashSet::new();
        neurons.retain(|n| seen.insert(n.id.clone()));
        let expected = leave_one_out(&space, &neurons, &chunks);
        reported += expected.len();
        assert_eq!(
            report(&space, &neurons, &chunks),
            expected,
            "case {case}: {neurons:#?}"
        );
    }
    // The generated cases flag candidates of every reason.
    assert!(reported > 300, "{reported}");
}

#[test]
fn every_reason_occurs_in_the_generated_cases() {
    let space = space();
    let chunks = chunks();
    let mut random = Lcg(0x5eed);
    let mut reasons = HashSet::new();
    for _ in 0..600 {
        let mut neurons = neurons(&mut random);
        let mut seen = HashSet::new();
        neurons.retain(|n| seen.insert(n.id.clone()));
        for candidate in graduation_report(&space, &neurons, &chunks) {
            reasons.insert(format!("{:?}", candidate.reason));
        }
    }
    assert_eq!(reasons.len(), 3, "{reasons:?}");
}
