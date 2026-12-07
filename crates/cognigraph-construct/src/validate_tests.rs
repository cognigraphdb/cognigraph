use std::collections::BTreeMap;

use super::*;
use crate::types::{EntityDef, RelationRule};

#[test]
fn large_candidate_validation_uses_indexed_membership_and_conflicts() {
    let entities = (0..4_001)
        .map(|index| EntityDef {
            name: format!("entity-{index}"),
            entity_type: "node".into(),
            aliases: Vec::new(),
        })
        .collect::<Vec<_>>();
    let space = SpaceType {
        id: "indexed-space".into(),
        name: String::new(),
        version: 1,
        description: String::new(),
        entities,
        relation_rules: vec![RelationRule {
            source: "entity-0".into(),
            relation: "LINKS".into(),
            target: "entity-1".into(),
            when_any: vec!["links".into()],
            require_in_sentence: Vec::new(),
            trigger_provenance: BTreeMap::new(),
        }],
    };
    let mut neurons = Vec::with_capacity(4_000);
    for index in 1..=2_000 {
        neurons.push(Neuron {
            id: format!("hint-{index}"),
            kind: NeuronKind::RelationHint,
            status: NeuronStatus::Accepted,
            evidence: vec!["reviewed evidence".into()],
            source: "entity-0".into(),
            relation: "LINKS".into(),
            target: format!("entity-{index}"),
            triggers: vec![format!("hint {index}")],
            ..Neuron::default()
        });
        neurons.push(Neuron {
            id: format!("blocker-{index}"),
            kind: NeuronKind::RelationBlocker,
            status: NeuronStatus::Accepted,
            evidence: vec!["reviewed evidence".into()],
            source: format!("entity-{index}"),
            relation: "LINKS".into(),
            target: "entity-0".into(),
            triggers: vec![format!("blocked {index}")],
            ..Neuron::default()
        });
    }

    validate_neurons(
        &NeuronSet {
            space_type: space.id.clone(),
            neurons,
        },
        &space,
    )
    .unwrap();
}

fn surface_space() -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "s",
        "entities": [
            {"name": "Acme", "type": "org", "aliases": []},
            {"name": "DataCloud", "type": "product", "aliases": []}
        ],
        "relation_rules": [
            {"source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
             "when_any": ["supplies DataCloud"]}
        ]
    }))
    .unwrap()
}

fn one(neuron: Neuron) -> Result<(), NeuronError> {
    validate_neurons(
        &NeuronSet {
            space_type: "s".into(),
            neurons: vec![neuron],
        },
        &surface_space(),
    )
}

fn alias(aliases: &[&str]) -> Neuron {
    Neuron {
        id: "acme-alias".into(),
        kind: NeuronKind::Alias,
        evidence: vec!["Acme Corp is Acme".into()],
        entity: "Acme".into(),
        aliases: aliases.iter().map(|alias| alias.to_string()).collect(),
        ..Neuron::default()
    }
}

fn triple(kind: NeuronKind, triggers: &[&str]) -> Neuron {
    Neuron {
        id: "acme-triple".into(),
        kind,
        evidence: vec!["Acme supplies DataCloud".into()],
        source: "Acme".into(),
        relation: "SUPPLIES".into(),
        target: "DataCloud".into(),
        triggers: triggers.iter().map(|trigger| trigger.to_string()).collect(),
        ..Neuron::default()
    }
}

#[test]
fn every_alias_must_hold_text() {
    one(alias(&["Acme Corp"])).unwrap();
    for aliases in [&["Acme Corp", ""][..], &[" "], &["\t", "Acme Corp"]] {
        assert_eq!(
            one(alias(aliases)),
            Err(NeuronError::BlankAlias("acme-alias".into())),
            "{aliases:?}"
        );
    }
    assert_eq!(
        one(alias(&[])),
        Err(NeuronError::EmptyAliases("acme-alias".into()))
    );
}

#[test]
fn every_hint_and_blocker_trigger_must_hold_text() {
    for kind in [NeuronKind::RelationHint, NeuronKind::RelationBlocker] {
        one(triple(kind, &["ships DataCloud"])).unwrap();
        for triggers in [&["ships DataCloud", " "][..], &[""], &["\t\n"]] {
            assert_eq!(
                one(triple(kind, triggers)),
                Err(NeuronError::BlankTrigger("acme-triple".into())),
                "{kind:?} {triggers:?}"
            );
        }
        assert_eq!(
            one(triple(kind, &[])),
            Err(NeuronError::EmptyTriggers("acme-triple".into())),
            "{kind:?}"
        );
    }
}

#[test]
fn a_hint_may_use_the_rule_template_placeholders() {
    // Placeholders only narrow a hint to its own triple's endpoints; signed
    // construction candidates already carry them.
    one(triple(
        NeuronKind::RelationHint,
        &["{source} ships {target}"],
    ))
    .unwrap();
}
