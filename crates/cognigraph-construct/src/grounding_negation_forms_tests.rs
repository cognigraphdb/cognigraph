//! Grounding revision 3: typographic contractions, `non`-prefixed words and
//! `neither` are negation. Revisions 1 and 2 are pinned by governed receipts
//! and keep their behaviour.
use super::*;

fn signal_space() -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "s",
        "entities": [
            {"name": "device", "type": "device", "aliases": []},
            {"name": "Signal", "type": "app", "aliases": []}
        ],
        "relation_rules": [
            {"source": "device", "relation": "RAN", "target": "Signal",
             "when_any": ["run the signal app"]}
        ]
    }))
    .unwrap()
}

fn supply_space() -> SpaceType {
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

fn license_space() -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "s",
        "entities": [
            {"name": "Licensor", "type": "party", "aliases": []},
            {"name": "Licensee", "type": "party", "aliases": []}
        ],
        "relation_rules": [
            {"source": "Licensor", "relation": "GRANTS_EXCLUSIVITY", "target": "Licensee",
             "when_any": ["exclusive license"]}
        ]
    }))
    .unwrap()
}

fn relations(revision: GroundingRevision, text: &str, space: &SpaceType) -> Vec<String> {
    ground_chunk_with_revision(revision, "c", text, space, &[])
        .into_iter()
        .map(|grounded| grounded.fact.relation)
        .collect()
}

#[test]
fn typographic_contractions_negate_under_revision_three_only() {
    let space = signal_space();
    for apostrophe in ['\'', '\u{2019}', '\u{02BC}'] {
        for verb in ["didn", "doesn", "couldn", "won", "can"] {
            let text = format!("The device {verb}{apostrophe}t run the Signal app build");
            assert!(
                relations(GroundingRevision::V3, &text, &space).is_empty(),
                "{text:?}"
            );
        }
    }
    let curly = "The device didn\u{2019}t run the Signal app build";
    for revision in [GroundingRevision::V1, GroundingRevision::V2] {
        assert_eq!(
            relations(revision, curly, &space),
            ["RAN"],
            "{revision:?} keeps its original reading"
        );
    }
    // An apostrophe that is not a contraction leaves the clause affirmative.
    assert_eq!(
        relations(
            GroundingRevision::V3,
            "The device\u{2019}s owner said it did run the Signal app build",
            &space
        ),
        ["RAN"]
    );
}

#[test]
fn a_non_prefix_negates_only_its_own_word() {
    for text in [
        "Licensor grants Licensee a non-exclusive license",
        "Licensor grants Licensee a Non-Exclusive license",
        "Licensor grants Licensee a nonexclusive license",
    ] {
        assert!(!affirms_phrase(text, "exclusiv"), "{text:?}");
        assert!(
            relations(GroundingRevision::V3, text, &license_space()).is_empty(),
            "{text:?}"
        );
        assert_eq!(
            relations(GroundingRevision::V2, text, &license_space()),
            ["GRANTS_EXCLUSIVITY"],
            "revision 2 keeps its original reading: {text:?}"
        );
    }
    // The prefix is word-local: the rest of the clause stays affirmative.
    let space = supply_space();
    let text = "Under a non-exclusive deal Acme supplies DataCloud.";
    assert_eq!(relations(GroundingRevision::V3, text, &space), ["SUPPLIES"]);
    assert!(affirms_phrase(text, "non-exclusive deal"));
    // Words that merely start with the letters stay affirmative before them.
    assert!(affirms_phrase(
        "Acme noted the exclusive license",
        "exclusive"
    ));
    assert!(affirms_phrase(
        "Acme signed a nondisclosure. It is exclusive",
        "exclusive"
    ));
}

#[test]
fn neither_negates_its_clause_under_revision_three_only() {
    let space = supply_space();
    let text = "Neither Acme supplies DataCloud nor Beta.";
    assert!(relations(GroundingRevision::V3, text, &space).is_empty());
    assert_eq!(relations(GroundingRevision::V2, text, &space), ["SUPPLIES"]);
    assert!(!affirms_phrase(
        "Acme neither supplies DataCloud nor resells it",
        "supplies DataCloud"
    ));
    // A clause boundary ends it, as for every other cue.
    assert!(affirms_phrase(
        "Neither party objected; Acme supplies DataCloud",
        "supplies DataCloud"
    ));
}

#[test]
fn live_grounding_and_affirmation_read_the_negation_forms() {
    assert!(matches!(
        GroundingRevision::default(),
        GroundingRevision::V3 | GroundingRevision::V4
    ));
    let space = signal_space();
    assert!(
        ground_chunk(
            "c",
            "The device didn\u{2019}t run the Signal app build",
            &space,
            &[]
        )
        .is_empty()
    );
    assert!(!affirms_phrase(
        "The device didn\u{2019}t run the Signal app build",
        "run the Signal app"
    ));
}

#[test]
fn a_non_prefix_cut_off_by_a_clause_boundary_negates_nothing_after_it() {
    // `non-` with no word before the boundary: the next clause is untouched.
    for text in [
        "Terms offered: non-; exclusive license for Licensee.",
        "Terms offered: non-\n\nexclusive license for Licensee.",
    ] {
        assert!(affirms_phrase(text, "exclusive license"), "{text:?}");
    }
    assert!(!affirms_phrase(
        "Terms offered: non- exclusive license for Licensee.",
        "exclusive license"
    ));
}

#[test]
fn each_revision_keeps_its_own_negation_index_for_one_prepared_text() {
    let space = supply_space();
    let text = PreparedText::new("It isn\u{2019}t true that Acme supplies DataCloud.");
    let earlier = PreparedText::new("Neither Acme supplies DataCloud nor Beta.");
    for prepared in [&text, &earlier] {
        let ground = |revision| GroundingPlan::new(revision, &space, &[]).ground("c", prepared);
        // Revision 2 first, then 3, then 2 again: each reads its own index.
        let v2 = ground(GroundingRevision::V2).len();
        let v3 = ground(GroundingRevision::V3).len();
        assert_eq!(
            ground(GroundingRevision::V2).len(),
            v2,
            "{}",
            prepared.text()
        );
        assert_ne!(v2, v3, "{}", prepared.text());
    }
}
