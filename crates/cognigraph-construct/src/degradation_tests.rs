//! A pathway is degraded when grounding with it alone finds its fact in no
//! chunk: a templated trigger is expanded against the endpoints, and a rule's
//! sentence gate (inherited by the hints that extend it) applies, exactly as
//! at ingest.

use super::*;

fn space(rule: serde_json::Value) -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "supply",
        "entities": [
            {"name": "Acme", "type": "company", "aliases": ["Acme Corp"]},
            {"name": "DataCloud", "type": "product", "aliases": []},
        ],
        "relation_rules": [rule],
    }))
    .unwrap()
}

fn chunks(texts: &[&str]) -> Vec<Chunk> {
    texts
        .iter()
        .enumerate()
        .map(|(index, text)| Chunk {
            id: format!("c{index}"),
            title: String::new(),
            text: (*text).into(),
        })
        .collect()
}

fn hint(triggers: &[&str]) -> Neuron {
    serde_json::from_value(serde_json::json!({
        "id": "hint-1", "type": "relation_hint", "status": "accepted",
        "confidence": 0.9, "rationale": "test", "evidence": ["quoted"],
        "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
        "triggers": triggers,
    }))
    .unwrap()
}

fn ids(degraded: &[DegradedPathway]) -> Vec<&str> {
    degraded.iter().map(|path| path.id.as_str()).collect()
}

#[test]
fn a_templated_rule_that_grounds_is_not_degraded() {
    let space = space(serde_json::json!({
        "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
        "when_any": ["supplies {target}"],
    }));
    let corpus = chunks(&["Acme Corp supplies DataCloud to hospitals."]);
    assert!(ids(&degradation_report(&space, &[], &corpus)).is_empty());
}

#[test]
fn a_templated_rule_whose_expansion_never_occurs_is_degraded() {
    let space = space(serde_json::json!({
        "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
        "when_any": ["supplies {target}"],
    }));
    let corpus = chunks(&["Acme supplies hospitals. DataCloud is popular."]);
    assert_eq!(ids(&degradation_report(&space, &[], &corpus)), ["rule:0"]);
}

#[test]
fn a_rule_that_fires_only_where_its_gate_refuses_is_degraded() {
    let space = space(serde_json::json!({
        "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
        "when_any": ["supplies"], "require_in_sentence": ["source"],
    }));
    let corpus = chunks(&["Acme is a vendor. Nimbus supplies DataCloud."]);
    assert_eq!(ids(&degradation_report(&space, &[], &corpus)), ["rule:0"]);
}

#[test]
fn a_gated_rule_that_grounds_is_not_degraded() {
    let space = space(serde_json::json!({
        "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
        "when_any": ["supplies"], "require_in_sentence": ["source"],
    }));
    let corpus = chunks(&["Acme supplies DataCloud."]);
    assert!(ids(&degradation_report(&space, &[], &corpus)).is_empty());
}

#[test]
fn a_templated_hint_that_grounds_is_not_degraded() {
    let space = space(serde_json::json!({
        "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
        "when_any": ["supplies"],
    }));
    let corpus = chunks(&["Acme ships DataCloud nightly. Acme supplies DataCloud."]);
    let report = degradation_report(&space, &[hint(&["ships {target}"])], &corpus);
    assert!(ids(&report).is_empty(), "{:?}", ids(&report));
}

#[test]
fn a_hint_inherits_the_gate_of_the_rule_it_extends() {
    let space = space(serde_json::json!({
        "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
        "when_any": ["supplies"], "require_in_sentence": ["source"],
    }));
    let corpus = chunks(&["Acme supplies DataCloud. Nimbus ships DataCloud."]);
    let report = degradation_report(&space, &[hint(&["ships"])], &corpus);
    assert_eq!(ids(&report), ["hint-1"]);
}

#[test]
fn a_hint_whose_trigger_the_rule_already_has_is_judged_by_that_trigger() {
    let space = space(serde_json::json!({
        "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
        "when_any": ["supplies"],
    }));
    let corpus = chunks(&["Acme supplies DataCloud."]);
    let report = degradation_report(&space, &[hint(&["supplies"])], &corpus);
    assert!(ids(&report).is_empty(), "{:?}", ids(&report));
}
