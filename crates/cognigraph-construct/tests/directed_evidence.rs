//! The evidence a directed proposal quotes: every occurrence of the quote is
//! judged and the first that passes every gate is stored; the quote is
//! bounded to at least three words and at most two sentences; a proposal
//! whose source and target are the same entity is refused.

use cognigraph_construct::directed::{DirectedProposal, gate_directed_proposals};
use cognigraph_construct::refusals::{DirectedGate, Refusal};
use cognigraph_construct::{Chunk, DirectedRelation, GroundedFact};

fn taxonomy() -> Vec<DirectedRelation> {
    vec![DirectedRelation {
        relation: "OWNS".into(),
        description: "The source owns the target.".into(),
        require_in_sentence: vec!["owns".into()],
    }]
}

fn owns(source: &str, target: &str, evidence: &str) -> DirectedProposal {
    DirectedProposal {
        source: source.into(),
        source_type: "person".into(),
        target: target.into(),
        target_type: "company".into(),
        relation: "OWNS".into(),
        evidence: evidence.into(),
        chunk_id: "c1".into(),
    }
}

fn gate(text: &str, proposal: DirectedProposal) -> (Vec<GroundedFact>, Vec<Refusal>) {
    let chunk = Chunk {
        id: "c1".into(),
        title: "test".into(),
        text: text.into(),
    };
    let (facts, _, refusals) = gate_directed_proposals(&[chunk], &taxonomy(), &[proposal], "test");
    (facts.into_iter().map(|(_, fact)| fact).collect(), refusals)
}

fn refused_by(text: &str, proposal: DirectedProposal) -> DirectedGate {
    let (facts, refusals) = gate(text, proposal);
    assert!(facts.is_empty(), "{facts:?}");
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    refusals[0].gate
}

fn accepted_span(text: &str, proposal: DirectedProposal) -> (usize, usize) {
    let (facts, refusals) = gate(text, proposal);
    assert!(refusals.is_empty(), "{refusals:?}");
    assert_eq!(facts.len(), 1);
    facts[0].trigger_span
}

const HEADED: &str = "Owns Acme outright\nThe register shows that Ann owns Acme outright.";

#[test]
fn a_quote_repeated_in_a_heading_is_accepted_at_its_later_occurrence() {
    let span = accepted_span(HEADED, owns("Ann", "Acme", "owns Acme outright"));
    let later = HEADED.rfind("owns Acme outright").unwrap();
    assert_eq!(span, (later, later + "owns Acme outright".len()));
    assert_ne!(
        later,
        HEADED.to_lowercase().find("owns acme outright").unwrap()
    );
}

#[test]
fn when_no_occurrence_passes_the_first_occurrence_is_the_refusal() {
    // Neither sentence names Bob: both occurrences fail the source gate.
    assert_eq!(
        refused_by(HEADED, owns("Bob", "Acme", "owns Acme outright")),
        DirectedGate::SourceNotInSentence
    );
    // The heading lacks the source and the second sentence the
    // vocabulary in an affirmed form: the heading's gate is reported.
    let text = "Owns Acme outright\nAnn never owns Acme outright.";
    assert_eq!(
        refused_by(text, owns("Ann", "Acme", "owns Acme outright")),
        DirectedGate::SourceNotInSentence
    );
}

#[test]
fn a_quote_below_three_words_is_too_short_and_three_words_is_enough() {
    let text = "Ann owns Acme.";
    assert_eq!(
        refused_by(text, owns("Ann", "Acme", "owns Acme")),
        DirectedGate::EvidenceTooShort
    );
    assert_eq!(
        refused_by(text, owns("Ann", "Acme", "  .  ")),
        DirectedGate::EvidenceTooShort
    );
    assert_eq!(
        accepted_span(text, owns("Ann", "Acme", "Ann owns Acme")),
        (0, 13)
    );
}

#[test]
fn a_quote_over_two_sentences_is_too_long_and_two_sentences_is_enough() {
    let text = "Ann owns Acme. It is large. It is old.";
    let two = "Ann owns Acme. It is large.";
    assert_eq!(
        accepted_span(text, owns("Ann", "Acme", two)),
        (0, two.len())
    );
    assert_eq!(
        refused_by(text, owns("Ann", "Acme", text)),
        DirectedGate::EvidenceTooLong
    );
}

#[test]
fn a_proposal_whose_endpoints_are_one_entity_is_a_self_loop() {
    let text = "Acme owns Acme Holdings.";
    assert_eq!(
        refused_by(text, owns("Acme", " acme ", text)),
        DirectedGate::SelfLoop
    );
    // Different entities whose names overlap are not a loop.
    assert_eq!(
        accepted_span(text, owns("Acme", "Acme Holdings", text)),
        (0, text.len())
    );
}

#[test]
fn the_new_gate_codes_are_stable() {
    assert_eq!(DirectedGate::SelfLoop.code(), "self_loop");
    assert_eq!(DirectedGate::EvidenceTooShort.code(), "evidence_too_short");
    assert_eq!(DirectedGate::EvidenceTooLong.code(), "evidence_too_long");
}
