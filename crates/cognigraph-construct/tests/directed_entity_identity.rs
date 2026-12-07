//! Directed construction stores an entity under an ASCII identity key. Two
//! names that share a key are one entity only when they are equal up to case
//! and whitespace; any other pair sharing a key is refused with
//! `entity_key_collision` instead of being merged into whichever name was
//! written first.

use async_trait::async_trait;
use cognigraph_construct::directed::{DIRECTED_POLICY, DirectedProposal, gate_directed_proposals};
use cognigraph_construct::ingest::entity_key;
use cognigraph_construct::refusals::DirectedGate;
use cognigraph_construct::{Chunk, DirectedRelation, directed_ingest};
use cognigraph_core::GraphBackend;
use cognigraph_embeddings::completion::CompletionProvider;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

fn taxonomy() -> Vec<DirectedRelation> {
    vec![DirectedRelation {
        relation: "OWNS".into(),
        description: "The source owns the target.".into(),
        require_in_sentence: vec!["owns".into()],
    }]
}

fn chunk(id: &str, text: &str) -> Chunk {
    Chunk {
        id: id.into(),
        title: "test".into(),
        text: text.into(),
    }
}

fn owns(source: &str, target: &str, evidence: &str, chunk_id: &str) -> DirectedProposal {
    DirectedProposal {
        source: source.into(),
        source_type: "entity".into(),
        target: target.into(),
        target_type: "entity".into(),
        relation: "OWNS".into(),
        evidence: evidence.into(),
        chunk_id: chunk_id.into(),
    }
}

#[test]
fn a_second_name_with_the_same_key_is_refused_not_merged() {
    for (first, second) in [
        ("C++", "C#"),
        ("5%", "$5"),
        ("\u{3b1}-synuclein", "\u{3b2}-synuclein"),
        ("\u{c6}r\u{f8} Holdings", "\u{d8}r\u{f8} Holdings"),
    ] {
        assert_eq!(entity_key(first), entity_key(second), "{first} / {second}");
        let one = format!("Ann owns {first} today.");
        let two = format!("Bob owns {second} today.");
        let (facts, entities, refusals) = gate_directed_proposals(
            &[chunk("c1", &one), chunk("c2", &two)],
            &taxonomy(),
            &[
                owns("Ann", first, &one, "c1"),
                owns("Bob", second, &two, "c2"),
            ],
            "test",
        );
        assert_eq!(facts.len(), 1, "{first} / {second}: {refusals:?}");
        assert_eq!(facts[0].1.fact.target, first);
        assert_eq!(refusals.len(), 1, "{first} / {second}");
        assert_eq!(refusals[0].gate, DirectedGate::EntityKeyCollision);
        assert_eq!(refusals[0].gate.code(), "entity_key_collision");
        assert!(refusals[0].reason.contains(first), "{}", refusals[0].reason);
        let mut names: Vec<&str> = entities.iter().map(|e| e.name.as_str()).collect();
        names.sort_unstable();
        let mut expected = vec!["Ann", first];
        expected.sort_unstable();
        assert_eq!(names, expected, "the refused name forks nothing");
    }
}

#[test]
fn the_entity_key_collision_gate_is_a_new_directed_policy_revision() {
    assert_eq!(DIRECTED_POLICY, "directed-policy-v4");
}

#[test]
fn endpoints_with_one_key_but_different_names_are_a_collision_not_a_loop() {
    let text = "C++ owns C# assets.";
    let (facts, _, refusals) = gate_directed_proposals(
        &[chunk("c1", text)],
        &taxonomy(),
        &[owns("C++", "C#", text, "c1")],
        "test",
    );
    assert!(facts.is_empty());
    assert_eq!(refusals[0].gate, DirectedGate::EntityKeyCollision);
    // The same name twice is still a self-loop.
    let text = "Acme owns ACME outright.";
    let (_, _, refusals) = gate_directed_proposals(
        &[chunk("c1", text)],
        &taxonomy(),
        &[owns("Acme", "ACME", text, "c1")],
        "test",
    );
    assert_eq!(refusals[0].gate, DirectedGate::SelfLoop);
}

#[test]
fn names_equal_up_to_case_and_whitespace_are_one_entity() {
    let one = "Ann owns Acme Corp shares.";
    let two = "Bob owns ACME  CORP shares.";
    let (facts, entities, refusals) = gate_directed_proposals(
        &[chunk("c1", one), chunk("c2", two)],
        &taxonomy(),
        &[
            owns("Ann", "Acme Corp", one, "c1"),
            owns("Bob", "ACME  CORP", two, "c2"),
        ],
        "test",
    );
    assert!(refusals.is_empty(), "{refusals:?}");
    assert_eq!(facts.len(), 2);
    let mut names: Vec<&str> = entities.iter().map(|e| e.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["Acme Corp", "Ann", "Bob"]);
}

struct Canned(Value);

#[async_trait]
impl CompletionProvider for Canned {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        Ok(self.0.clone())
    }
    fn model_name(&self) -> &str {
        "canned"
    }
}

fn nominate(source: &str, target: &str, text: &str, chunk_id: &str) -> Canned {
    Canned(json!({"facts": [{
        "source": source, "source_type": "entity",
        "target": target, "target_type": "entity",
        "relation": "OWNS", "evidence": text, "chunk_id": chunk_id
    }]}))
}

#[tokio::test]
async fn a_name_sharing_a_stored_entity_key_is_refused_and_an_equal_name_adopts_it() {
    let backend = NativeBackend::new();
    let first = "Bob owns C# tooling.";
    let outcome = directed_ingest(
        &backend,
        "s",
        &taxonomy(),
        &[chunk("c1", first)],
        &nominate("Bob", "C#", first, "c1"),
    )
    .await
    .unwrap();
    assert_eq!(outcome.facts_grounded, 1);

    let second = "Ann owns C++ tooling.";
    let outcome = directed_ingest(
        &backend,
        "s",
        &taxonomy(),
        &[chunk("c2", second)],
        &nominate("Ann", "C++", second, "c2"),
    )
    .await
    .unwrap();
    assert_eq!(outcome.facts_grounded, 0, "{:?}", outcome.refusals);
    assert_eq!(outcome.refusals.len(), 1);
    assert_eq!(outcome.refusals[0].gate, DirectedGate::EntityKeyCollision);
    assert!(
        outcome.refusals[0].reason.contains("C#"),
        "{}",
        outcome.refusals[0].reason
    );
    let stored = backend
        .get_document("entities", "c")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored["name"], "C#");

    let third = "Cy owns c# tooling.";
    let outcome = directed_ingest(
        &backend,
        "s",
        &taxonomy(),
        &[chunk("c3", third)],
        &nominate("Cy", "c#", third, "c3"),
    )
    .await
    .unwrap();
    assert_eq!(outcome.facts_grounded, 1, "{:?}", outcome.refusals);
    let stored = backend
        .get_document("entities", "c")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored["name"], "C#",
        "an equal name adopts the stored identity"
    );

    // The stored name is looked up under the NFC key the gates use: a
    // decomposed accent keys like the composed one.
    let fourth = "Bob owns Caf$ shares.";
    directed_ingest(
        &backend,
        "s",
        &taxonomy(),
        &[chunk("c4", fourth)],
        &nominate("Bob", "Caf$", fourth, "c4"),
    )
    .await
    .unwrap();
    let fifth = "Ann owns Cafe\u{301} shares.";
    let outcome = directed_ingest(
        &backend,
        "s",
        &taxonomy(),
        &[chunk("c5", fifth)],
        &nominate("Ann", "Cafe\u{301}", fifth, "c5"),
    )
    .await
    .unwrap();
    assert_eq!(outcome.facts_grounded, 0, "{:?}", outcome.refusals);
    assert_eq!(outcome.refusals[0].gate, DirectedGate::EntityKeyCollision);
}
