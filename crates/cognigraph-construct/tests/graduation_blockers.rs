//! Blocker inertness in the graduation report. A blocker is inert only when
//! its forbidden fact does not ground with every veto on that triple
//! removed. When another accepted blocker alone holds the fact back, the
//! blocker is covered by others, so retiring everything reported inert never
//! lets a forbidden fact ground.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use cognigraph_construct::*;
use serde_json::json;

fn space() -> SpaceType {
    serde_json::from_value(json!({
        "id": "supply",
        "entities": [
            {"name": "Acme", "type": "company", "aliases": []},
            {"name": "DataCloud", "type": "product", "aliases": []},
        ],
        "relation_rules": [{
            "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
            "when_any": ["supplies"],
        }],
    }))
    .unwrap()
}

fn chunks() -> Vec<Chunk> {
    [
        ("c1", "Acme supplies DataCloud. A recall notice followed."),
        ("c2", "Acme supplies DataCloud. An audit notice followed."),
    ]
    .into_iter()
    .map(|(id, text)| Chunk {
        id: id.into(),
        title: String::new(),
        text: text.into(),
    })
    .collect()
}

fn blocker(id: &str, source: &str, target: &str, phrases: &[&str]) -> Neuron {
    Neuron {
        id: id.into(),
        kind: NeuronKind::RelationBlocker,
        status: NeuronStatus::Accepted,
        source: source.into(),
        relation: "SUPPLIES".into(),
        target: target.into(),
        triggers: phrases.iter().map(|p| p.to_string()).collect(),
        evidence: vec!["synthetic".into()],
        ..Neuron::default()
    }
}

fn supplies(id: &str, phrases: &[&str]) -> Neuron {
    blocker(id, "Acme", "DataCloud", phrases)
}

const BOTH: [&str; 2] = ["recall notice", "audit notice"];

/// The report as `(neuron id, reason)`, sorted.
fn reasons(neurons: &[Neuron]) -> Vec<(String, GraduationReason)> {
    let mut found: Vec<_> = graduation_report(&space(), neurons, &chunks())
        .into_iter()
        .map(|candidate| (candidate.neuron_id, candidate.reason))
        .collect();
    found.sort_by(|left, right| left.0.cmp(&right.0));
    found
}

fn covered(ids: &[&str]) -> Vec<(String, GraduationReason)> {
    ids.iter()
        .map(|id| (id.to_string(), GraduationReason::CoveredByOthers))
        .collect()
}

#[test]
fn a_single_blocker_that_holds_its_fact_back_is_not_reported() {
    assert_eq!(reasons(&[supplies("b1", &BOTH)]), vec![]);
}

#[test]
fn two_blockers_covering_the_same_fact_are_covered_by_each_other() {
    let neurons = [supplies("b1", &BOTH), supplies("b2", &BOTH)];
    assert_eq!(reasons(&neurons), covered(&["b1", "b2"]));
}

#[test]
fn three_blockers_covering_the_same_fact_are_covered_by_the_others() {
    let neurons = [
        supplies("b1", &BOTH),
        supplies("b2", &BOTH),
        supplies("b3", &BOTH),
    ];
    assert_eq!(reasons(&neurons), covered(&["b1", "b2", "b3"]));
}

#[test]
fn a_blocker_covering_only_part_of_the_fact_leaves_the_other_load_bearing() {
    // b1 vetoes both chunks, b2 only the second: without b1 the fact grounds
    // in the first chunk, so b1 holds it back; b2 is covered by b1.
    let neurons = [supplies("b1", &BOTH), supplies("b2", &["audit notice"])];
    assert_eq!(reasons(&neurons), covered(&["b2"]));
}

#[test]
fn a_blocker_whose_fact_never_grounds_is_inert_alone_or_with_others() {
    let never = |id: &str| blocker(id, "DataCloud", "Acme", &["recall notice"]);
    assert_eq!(
        reasons(&[never("b1")]),
        vec![("b1".to_string(), GraduationReason::InertBlocker)]
    );
    assert_eq!(
        reasons(&[never("b1"), never("b2"), supplies("b3", &BOTH)]),
        vec![
            ("b1".to_string(), GraduationReason::InertBlocker),
            ("b2".to_string(), GraduationReason::InertBlocker),
        ]
    );
}

fn fixtures() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/semantic-neurons"
    ))
}

fn grounded(space: &SpaceType, neurons: &[Neuron], chunks: &[Chunk]) -> HashSet<Fact> {
    let config = effective_config(space, neurons);
    let vetoes = effective_vetoes(neurons);
    chunks
        .iter()
        .flat_map(|chunk| ground_chunk(&chunk.id, &chunk.text, &config, &vetoes))
        .map(|fact| fact.fact)
        .collect()
}

/// Over the public policy-speech corpus with its accepted hints, every
/// triple the base ontology grounds gets two blockers vetoing it wherever it
/// grounds, half of them a third blocker covering only its first trigger,
/// and one blocker targets a triple that never grounds. Retiring every
/// blocker the report marks inert must leave every blocked fact blocked.
#[test]
fn retiring_every_inert_blocker_never_lets_a_forbidden_fact_ground() {
    let space: SpaceType = serde_json::from_str(
        &std::fs::read_to_string(fixtures().join("space_types/demo_policy_speech.json")).unwrap(),
    )
    .unwrap();
    let set: NeuronSet = serde_json::from_str(
        &std::fs::read_to_string(fixtures().join("neurons/demo_policy_speech.neurons.json"))
            .unwrap(),
    )
    .unwrap();
    let chunks: Vec<Chunk> =
        std::fs::read_to_string(fixtures().join("chunks/state_of_the_union_2024.chunks.jsonl"))
            .unwrap()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();

    let hinted: HashSet<Fact> = set
        .neurons
        .iter()
        .filter(|n| n.kind == NeuronKind::RelationHint)
        .map(|n| Fact {
            source: n.source.clone(),
            relation: n.relation.clone(),
            target: n.target.clone(),
        })
        .collect();
    // Triggers per base-grounded triple that no hint touches.
    let mut triggers: std::collections::BTreeMap<(String, String, String), BTreeSet<String>> =
        Default::default();
    for chunk in &chunks {
        for grounded in ground_chunk(&chunk.id, &chunk.text, &space, &[]) {
            if !hinted.contains(&grounded.fact) {
                triggers
                    .entry((
                        grounded.fact.source,
                        grounded.fact.relation,
                        grounded.fact.target,
                    ))
                    .or_default()
                    .insert(grounded.trigger);
            }
        }
    }
    assert!(triggers.len() >= 2, "the corpus grounds facts to block");

    let mut neurons = set.neurons.clone();
    let make = |id: String,
                (source, relation, target): &(String, String, String),
                phrases: Vec<String>| Neuron {
        id,
        kind: NeuronKind::RelationBlocker,
        status: NeuronStatus::Accepted,
        source: source.clone(),
        relation: relation.clone(),
        target: target.clone(),
        triggers: phrases,
        evidence: vec!["synthetic".into()],
        ..Neuron::default()
    };
    for (index, (triple, phrases)) in triggers.iter().enumerate() {
        let all: Vec<String> = phrases.iter().cloned().collect();
        neurons.push(make(format!("block-{index}-a"), triple, all.clone()));
        neurons.push(make(format!("block-{index}-b"), triple, all.clone()));
        if index % 2 == 0 {
            neurons.push(make(
                format!("block-{index}-c"),
                triple,
                vec![all[0].clone()],
            ));
        }
    }
    let (source, relation, target) = triggers.keys().next().unwrap().clone();
    neurons.push(make(
        "block-never".into(),
        &(target, relation, source),
        vec!["the".into()],
    ));

    let report = graduation_report(&space, &neurons, &chunks);
    let inert: HashSet<&str> = report
        .iter()
        .filter(|c| c.reason == GraduationReason::InertBlocker)
        .map(|c| c.neuron_id.as_str())
        .collect();

    let kept: Vec<Neuron> = neurons
        .iter()
        .filter(|n| !inert.contains(n.id.as_str()))
        .cloned()
        .collect();
    let before = grounded(&space, &neurons, &chunks);
    let after = grounded(&space, &kept, &chunks);
    for (source, relation, target) in triggers.keys() {
        let fact = Fact {
            source: source.clone(),
            relation: relation.clone(),
            target: target.clone(),
        };
        assert!(!before.contains(&fact), "{fact:?} is blocked to begin with");
        assert!(
            !after.contains(&fact),
            "{fact:?} grounds again once the blockers reported inert ({inert:?}) are retired"
        );
    }
    assert!(
        report
            .iter()
            .any(|c| c.reason == GraduationReason::CoveredByOthers
                && c.neuron_id.starts_with("block-")),
        "the overlapping blockers are reported"
    );
}
