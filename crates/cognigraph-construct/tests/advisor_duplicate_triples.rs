//! A space type may hold two rules on one triple (a hand-edited one can).
//! The gate advisor reports each rule's own grounding counts: one rule's
//! statistics are never handed to another, nor summed across both.

use cognigraph_construct::*;
use serde_json::json;

/// Two SUPPLIES rules on Acme -> DataCloud, told apart by their authored
/// gate: the first fires on "acquired" (no gate), the second on "bought"
/// (gated on the source).
fn space() -> SpaceType {
    serde_json::from_value(json!({
        "id": "twins",
        "entities": [
            {"name": "Acme", "type": "company", "aliases": []},
            {"name": "DataCloud", "type": "product", "aliases": []},
        ],
        "relation_rules": [
            {
                "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
                "when_any": ["acquired"],
            },
            {
                "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
                "when_any": ["bought"],
                "require_in_sentence": ["source"],
            },
        ],
    }))
    .unwrap()
}

fn chunk(id: &str, text: &str) -> Chunk {
    Chunk {
        id: id.into(),
        title: String::new(),
        text: text.into(),
    }
}

/// `(grounds_ungated, reason)` of the rule with no gate and of the gated one.
fn per_rule(chunks: &[Chunk]) -> ((usize, String), (usize, String)) {
    let report = advise_gates(&space(), &[], chunks);
    assert_eq!(report.rules.len(), 2);
    let find = |gated: bool| {
        let advice = report
            .rules
            .iter()
            .find(|advice| advice.current_gate.is_empty() != gated)
            .unwrap();
        (advice.grounds_ungated, advice.reason.clone())
    };
    (find(false), find(true))
}

#[test]
fn only_the_second_rule_on_a_triple_grounds_and_is_reported_as_grounding() {
    let (first, second) = per_rule(&[chunk("c1", "Acme bought DataCloud.")]);
    assert_eq!(first.0, 0, "the first rule never fires: {first:?}");
    assert!(
        first.1.contains("no trigger occurrence grounds anywhere"),
        "{first:?}"
    );
    assert_eq!(second.0, 1, "the second rule grounds: {second:?}");
    assert!(!second.1.contains("no trigger occurrence"), "{second:?}");
}

#[test]
fn two_rules_on_a_triple_that_both_ground_each_report_their_own_count() {
    let (first, second) = per_rule(&[
        chunk("c1", "Acme acquired DataCloud."),
        chunk("c2", "Acme bought DataCloud."),
        chunk("c3", "Acme bought DataCloud again."),
    ]);
    assert_eq!((first.0, second.0), (1, 2), "{first:?} {second:?}");
}

#[test]
fn each_rule_on_a_triple_is_named_by_its_own_triggers() {
    let report = advise_gates(&space(), &[], &[chunk("c1", "Acme bought DataCloud.")]);
    let mut named: Vec<(Vec<String>, usize)> = report
        .rules
        .iter()
        .map(|advice| (advice.triggers.clone(), advice.grounds_ungated))
        .collect();
    named.sort();
    assert_eq!(
        named,
        vec![
            (vec!["acquired".to_string()], 0),
            (vec!["bought".to_string()], 1)
        ]
    );
}

#[test]
fn a_gate_blocking_one_rule_on_a_triple_is_not_hidden_by_the_other_rule() {
    // In one chunk the "acquired" sentence lacks Acme and the "bought"
    // sentence names it: a source gate blocks only the first rule.
    let report = advise_gates(
        &space(),
        &[],
        &[chunk(
            "c1",
            "DataCloud was acquired. Acme bought DataCloud.",
        )],
    );
    let acquired = report
        .rules
        .iter()
        .find(|advice| advice.triggers == ["acquired"])
        .unwrap();
    assert_eq!(acquired.grounds_ungated, 1);
    assert_eq!(
        (acquired.source_gate.grounds, acquired.source_gate.blocked),
        (0, 1),
        "{acquired:?}"
    );
}
