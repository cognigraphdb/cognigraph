//! Grounding revision 4: an entity surface counts in the sentence gate, and a
//! template's placeholder surface at the edge of its match counts, only at
//! Unicode word boundaries (the same rule as the directed endpoint check).
//! Live mentions use the same rule. Revisions 1 to 3 are pinned by governed
//! receipts and keep matching inside longer words.
use super::*;

fn gated_space() -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "s",
        "entities": [
            {"name": "Acme Corporation", "type": "org", "aliases": ["AC"]},
            {"name": "DataCloud", "type": "product", "aliases": []}
        ],
        "relation_rules": [
            {"source": "Acme Corporation", "relation": "SUPPLIES", "target": "DataCloud",
             "when_any": ["supplies DataCloud"], "require_in_sentence": ["source"]}
        ]
    }))
    .unwrap()
}

fn template_space() -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "s",
        "entities": [
            {"name": "Acme", "type": "org", "aliases": []},
            {"name": "Beta", "type": "org", "aliases": []}
        ],
        "relation_rules": [
            {"source": "Acme", "relation": "ACQUIRED", "target": "Beta",
             "when_any": ["{source} acquired {target}"]}
        ]
    }))
    .unwrap()
}

fn count(revision: GroundingRevision, text: &str, space: &SpaceType) -> usize {
    ground_chunk_with_revision(revision, "c", text, space, &[]).len()
}

#[test]
fn a_gate_surface_inside_a_longer_word_does_not_pass_under_revision_four() {
    let space = gated_space();
    for text in [
        "The accountant supplies DataCloud.",
        "Vacation staff supplies DataCloud.",
    ] {
        assert_eq!(count(GroundingRevision::V4, text, &space), 0, "{text}");
        for pinned in [
            GroundingRevision::V1,
            GroundingRevision::V2,
            GroundingRevision::V3,
        ] {
            assert_eq!(count(pinned, text, &space), 1, "{pinned:?} {text}");
        }
    }
    for text in [
        "AC supplies DataCloud.",
        "AC's team supplies DataCloud.",
        "The AC-led team supplies DataCloud.",
        "(AC) supplies DataCloud.",
        "Acme Corporation supplies DataCloud.",
    ] {
        assert_eq!(count(GroundingRevision::V4, text, &space), 1, "{text}");
    }
}

#[test]
fn a_template_surface_at_the_edge_of_its_match_needs_a_word_boundary() {
    let space = template_space();
    for text in [
        "Megacme acquired Beta.",
        "Acme acquired Betamax.",
        "\u{e9}Acme acquired Beta.",
        "Acme acquired Beta_2 shares.",
    ] {
        assert_eq!(count(GroundingRevision::V4, text, &space), 0, "{text}");
        assert_eq!(count(GroundingRevision::V3, text, &space), 1, "{text}");
    }
    for text in [
        "Acme acquired Beta.",
        "Acme acquired Beta's assets.",
        "Mega-Acme acquired Beta.",
        "Acme acquired Beta",
    ] {
        assert_eq!(count(GroundingRevision::V4, text, &space), 1, "{text}");
    }
    // A later complete occurrence is still found after an inside-word one.
    assert_eq!(
        count(
            GroundingRevision::V4,
            "Megacme acquired Beta; Acme acquired Beta.",
            &space
        ),
        1
    );
}

#[test]
fn live_mentions_need_word_boundaries_but_the_pinned_matcher_does_not() {
    let space = gated_space();
    let text = "The accountant filed the report.";
    let live: Vec<&str> = mentions(text, &space.entities)
        .into_iter()
        .map(|entity| entity.name.as_str())
        .collect();
    assert!(live.is_empty(), "{live:?}");
    let pinned: Vec<&str> = MentionMatcher::substring(&space.entities)
        .mentioned(&PreparedText::new(text))
        .into_iter()
        .map(|entity| entity.name.as_str())
        .collect();
    assert_eq!(pinned, ["Acme Corporation"]);
    let named: Vec<&str> = mentions("Ask AC about DataCloud.", &space.entities)
        .into_iter()
        .map(|entity| entity.name.as_str())
        .collect();
    assert_eq!(named, ["Acme Corporation", "DataCloud"]);
}

#[test]
fn live_grounding_uses_revision_four() {
    assert_eq!(GroundingRevision::default(), GroundingRevision::V4);
    assert!(
        ground_chunk(
            "c",
            "The accountant supplies DataCloud.",
            &gated_space(),
            &[]
        )
        .is_empty()
    );
    // Revision 4 keeps the revision 3 negation forms.
    assert!(
        ground_chunk(
            "c",
            "It isn\u{2019}t true that Acme acquired Beta.",
            &template_space(),
            &[]
        )
        .is_empty()
    );
}

#[test]
fn only_the_placeholder_edges_of_a_template_need_a_word_boundary() {
    let space: SpaceType = serde_json::from_value(serde_json::json!({
        "id": "s",
        "entities": [
            {"name": "Acme", "type": "org", "aliases": []},
            {"name": "Beta", "type": "org", "aliases": []}
        ],
        "relation_rules": [
            {"source": "Acme", "relation": "ACQUIRED", "target": "Beta",
             "when_any": ["acquisition of {target}"]},
            {"source": "Beta", "relation": "ACQUIRED", "target": "Acme",
             "when_any": ["{target} bought"]}
        ]
    }))
    .unwrap();
    // The literal edge of a template, like a literal trigger, matches as
    // written; only the placeholder edge is word-bounded.
    for (text, expected) in [
        ("The reacquisition of Beta closed.", 1),
        ("The acquisition of Betamax closed.", 0),
        ("Acme boughtout the rest.", 1),
        ("Megacme bought the rest.", 0),
    ] {
        assert_eq!(
            count(GroundingRevision::V4, text, &space),
            expected,
            "{text}"
        );
    }
}

#[test]
fn a_literal_trigger_is_not_word_bounded() {
    assert_eq!(
        count(
            GroundingRevision::V4,
            "AC resupplies DataCloud.",
            &gated_space()
        ),
        1
    );
}

#[test]
fn a_bounded_occurrence_after_an_embedded_one_is_found() {
    assert!(!contains_word_bounded("accountant", "ac"));
    assert!(contains_word_bounded("vacation ac", "ac"));
    // An occurrence overlapping an earlier embedded one still counts.
    assert!(contains_word_bounded("xa a a", "a a"));
    assert!(contains_word_bounded("\u{e9} ac", "ac"));
    assert!(!contains_word_bounded("\u{e9}ac", "ac"));
    assert!(!contains_word_bounded("ac\u{301}", "ac"));
    assert!(!contains_word_bounded("anything", ""));
}
