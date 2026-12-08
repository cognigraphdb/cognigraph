//! Grounding semantics a compiled plan must keep: which vetoes apply, where
//! a trigger's span ends when folding changes its byte length, and which
//! template expansion is tried first.

use super::*;

fn space(rules: Vec<RelationRule>) -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "s",
        "entities": [
            {"name": "Acme", "type": "org", "aliases": ["A1", "A2"]},
            {"name": "DataCloud", "type": "product", "aliases": ["B1", "B2"]}
        ],
        "relation_rules": []
    }))
    .map(|mut space: SpaceType| {
        space.relation_rules = rules;
        space
    })
    .unwrap()
}

fn rule(relation: &str, triggers: &[&str]) -> RelationRule {
    RelationRule {
        source: "Acme".into(),
        relation: relation.into(),
        target: "DataCloud".into(),
        when_any: triggers.iter().map(|t| t.to_string()).collect(),
        require_in_sentence: Vec::new(),
        trigger_provenance: Default::default(),
    }
}

fn veto(relation: &str, phrases: &[&str]) -> VetoRule {
    VetoRule {
        source: "Acme".into(),
        relation: relation.into(),
        target: "DataCloud".into(),
        when_any: phrases.iter().map(|p| p.to_string()).collect(),
    }
}

#[test]
fn a_blank_veto_phrase_vetoes_nothing() {
    let config = space(vec![rule("SUPPLIES", &["supplies"])]);
    let text = "Acme  supplies   DataCloud.";
    let grounded = ground_chunk("c", text, &config, &[veto("SUPPLIES", &["  ", "", " \t"])]);
    assert_eq!(grounded.len(), 1);
}

#[test]
fn a_veto_applies_only_to_its_own_triple() {
    let config = space(vec![
        rule("SUPPLIES", &["supplies"]),
        rule("HOSTS", &["hosts"]),
    ]);
    let text = "Acme supplies and hosts DataCloud in the DRILL scenario.";
    let grounded = ground_chunk("c", text, &config, &[veto("HOSTS", &["drill"])]);
    let relations: Vec<&str> = grounded.iter().map(|g| g.fact.relation.as_str()).collect();
    assert_eq!(relations, ["SUPPLIES"]);
}

#[test]
fn a_trigger_whose_fold_changes_length_spans_exactly_its_text() {
    // `İ` folds to two characters (2 bytes to 3); the Kelvin sign `K`
    // folds to `k` (3 bytes to 1).
    for trigger in ["İmports", "\u{212A}nows"] {
        let config = space(vec![rule("REL", &[trigger])]);
        let text = format!("Ωmega says Acme {trigger} DataCloud.");
        let grounded = ground_chunk("c", &text, &config, &[]);
        assert_eq!(grounded.len(), 1, "{trigger}");
        let (start, end) = grounded[0].trigger_span;
        assert_eq!(&text[start..end], trigger);
    }
}

#[test]
fn template_expansions_try_every_target_for_a_source_before_the_next_source() {
    let config = space(vec![rule("PAIRS", &["{source} and {target}"])]);
    let text = "First A2 and B1, then A1 and B2.";
    let grounded = ground_chunk("c", text, &config, &[]);
    assert_eq!(grounded[0].trigger, "A1 and B2");
    let (start, end) = grounded[0].trigger_span;
    assert_eq!(&text[start..end], "A1 and B2");
}
