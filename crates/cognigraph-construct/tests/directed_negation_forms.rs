//! Directed construction reads the same negation forms as rule grounding: a
//! word-local `non` prefix, `neither`, and a contraction written with a
//! typographic apostrophe stop the relation's vocabulary from being affirmed.
//! Because this changes which proposals survive, it is a new policy revision.

use cognigraph_construct::directed::{DIRECTED_POLICY, DirectedProposal, gate_directed_proposals};
use cognigraph_construct::refusals::DirectedGate;
use cognigraph_construct::{Chunk, DirectedRelation};

fn taxonomy() -> Vec<DirectedRelation> {
    vec![DirectedRelation {
        relation: "GRANTS_EXCLUSIVITY".into(),
        description: "one party grants another exclusive rights".into(),
        require_in_sentence: vec!["exclusiv".into()],
    }]
}

fn gate(text: &str) -> (usize, Vec<DirectedGate>) {
    let chunk = Chunk {
        id: "c1".into(),
        title: "licence".into(),
        text: text.into(),
    };
    let proposal = DirectedProposal {
        source: "Licensor".into(),
        source_type: "party".into(),
        target: "Licensee".into(),
        target_type: "party".into(),
        relation: "GRANTS_EXCLUSIVITY".into(),
        evidence: text.into(),
        chunk_id: "c1".into(),
    };
    let (facts, _, refusals) = gate_directed_proposals(
        &[chunk],
        &taxonomy(),
        &[proposal],
        &format!("directed:test@{DIRECTED_POLICY}"),
    );
    (
        facts.len(),
        refusals.iter().map(|refusal| refusal.gate).collect(),
    )
}

#[test]
fn negation_forms_do_not_affirm_directed_vocabulary() {
    for text in [
        "Licensor grants Licensee a non-exclusive license.",
        "Licensor grants Licensee a Non-Exclusive license.",
        "Licensor grants Licensee a nonexclusive license.",
        "Licensor didn\u{2019}t grant Licensee an exclusive license.",
        "Licensor didn\u{02BC}t grant Licensee an exclusive license.",
        "Neither Licensor grants Licensee an exclusive license nor any other party.",
    ] {
        assert_eq!(
            gate(text),
            (0, vec![DirectedGate::VocabularyNotAffirmed]),
            "{text}"
        );
    }
}

#[test]
fn a_non_prefix_on_another_word_leaves_the_vocabulary_affirmed() {
    for text in [
        "Licensor grants Licensee an exclusive license under a non-disclosure clause.",
        "Under a nondisclosure clause Licensor grants Licensee an exclusive license.",
        "Licensor didn't hesitate; Licensor grants Licensee an exclusive license.",
    ] {
        assert_eq!(gate(text), (1, Vec::new()), "{text}");
    }
}

#[test]
fn the_negation_forms_gate_is_a_new_directed_policy_revision() {
    assert_ne!(DIRECTED_POLICY, "directed-policy-v2");
}
