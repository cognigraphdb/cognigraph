//! Space types are not validated like neurons, so grounding itself ignores a
//! blank or whitespace-only entity surface and a whitespace-only trigger: an
//! empty alias would otherwise be "mentioned" in every chunk and satisfy every
//! sentence gate, and a trigger of one space would ground at the first space.
use super::*;

fn space(acme_aliases: &[&str], triggers: &[&str], gate_source: bool) -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "s",
        "entities": [
            {"name": "Acme", "type": "org", "aliases": acme_aliases},
            {"name": "DataCloud", "type": "product", "aliases": []},
            {"name": "Beta", "type": "org", "aliases": []}
        ],
        "relation_rules": [
            {"source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
             "when_any": triggers,
             "require_in_sentence": if gate_source { vec!["source"] } else { Vec::<&str>::new() }}
        ]
    }))
    .unwrap()
}

fn grounded(text: &str, space: &SpaceType) -> usize {
    ground_chunk("c", text, space, &[]).len()
}

#[test]
fn a_blank_alias_does_not_satisfy_a_sentence_gate() {
    let off_subject = "Beta supplies DataCloud. Acme is elsewhere.";
    for aliases in [vec![""], vec!["   "], vec!["\t"]] {
        let gated = space(&aliases, &["supplies DataCloud"], true);
        assert_eq!(grounded(off_subject, &gated), 0, "{aliases:?}");
        assert_eq!(
            grounded("Acme supplies DataCloud.", &gated),
            1,
            "{aliases:?}"
        );
    }
}

#[test]
fn a_blank_alias_is_not_a_mention() {
    for alias in ["", "  "] {
        let space = space(&[alias], &["supplies DataCloud"], false);
        let named: Vec<&str> = mentions("Beta ships parts.", &space.entities)
            .into_iter()
            .map(|entity| entity.name.as_str())
            .collect();
        assert_eq!(named, ["Beta"], "{alias:?}");
    }
}

#[test]
fn a_whitespace_only_trigger_never_grounds() {
    for trigger in ["", " ", "  ", "\t"] {
        let space = space(&[], &[trigger], false);
        assert_eq!(
            grounded("Beta ships  parts.\tAcme waits.", &space),
            0,
            "{trigger:?}"
        );
    }
    // A real trigger next to a blank one still grounds, by the real one.
    let space = space(&[], &[" ", "supplies DataCloud"], false);
    let facts = ground_chunk("c", "Acme supplies DataCloud.", &space, &[]);
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].trigger, "supplies DataCloud");
}

#[test]
fn a_template_never_expands_through_a_blank_alias() {
    // `{source}` alone would expand to the blank alias; only real surfaces
    // are expanded.
    let space = space(&["", " "], &["{source} supplies"], false);
    assert_eq!(grounded("Beta  supplies DataCloud.", &space), 0);
    assert_eq!(grounded("Acme supplies DataCloud.", &space), 1);
}
