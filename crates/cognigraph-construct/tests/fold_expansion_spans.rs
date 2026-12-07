//! A character whose lower case is longer than itself (U+0130 folds to `i`
//! and a combining dot) must not let a trigger match end or begin inside its
//! expansion: such a match would map to a span one letter short, which the
//! writer refuses for the whole ingest batch. The occurrence is skipped and
//! a later whole occurrence, if any, grounds instead.

use cognigraph_construct::{
    Chunk, EntityDef, GroundingRevision, RelationRule, SpaceType, ground_chunk,
    ground_chunk_with_revision, ingest_chunks,
};
use cognigraph_native::NativeBackend;

/// One rule, `trigger` its only phrase.
fn space(trigger: &str) -> SpaceType {
    SpaceType {
        id: "deals".into(),
        name: "deals".into(),
        version: 1,
        description: String::new(),
        entities: [("Acme", "company"), ("Harbi", "company")]
            .into_iter()
            .map(|(name, kind)| EntityDef {
                name: name.into(),
                entity_type: kind.into(),
                aliases: Vec::new(),
            })
            .collect(),
        relation_rules: vec![RelationRule {
            source: "Acme".into(),
            relation: "ACQUIRED".into(),
            target: "Harbi".into(),
            when_any: vec![trigger.into()],
            require_in_sentence: Vec::new(),
            trigger_provenance: Default::default(),
        }],
    }
}

fn chunk(id: &str, text: &str) -> Chunk {
    Chunk {
        id: id.into(),
        title: id.into(),
        text: text.into(),
    }
}

/// The writer's condition: the span slices the original text to the trigger.
fn span_valid(text: &str, trigger: &str, (start, end): (usize, usize)) -> bool {
    start < end
        && text
            .get(start..end)
            .is_some_and(|slice| slice.to_lowercase() == trigger.to_lowercase())
}

#[test]
fn a_match_ending_inside_an_expansion_is_not_an_occurrence() {
    let text = "Acme acquired HARB\u{130} last year.";
    // A plain trigger under every revision; a template under the revisions
    // before word-bounded placeholders (the current one refuses the
    // combining dot as a word character).
    let mut cases = Vec::new();
    for revision in [
        GroundingRevision::V1,
        GroundingRevision::V2,
        GroundingRevision::V3,
        GroundingRevision::V4,
    ] {
        cases.push((revision, "acquired harbi"));
        cases.push((revision, "acquired {target}"));
    }
    for (revision, trigger) in cases {
        let grounded = ground_chunk_with_revision(revision, "c1", text, &space(trigger), &[]);
        for fact in &grounded {
            assert!(
                span_valid(text, &fact.trigger, fact.trigger_span),
                "{revision:?} `{trigger}`: span {:?} does not slice the text to `{}`",
                fact.trigger_span,
                fact.trigger
            );
        }
        assert!(
            grounded.is_empty(),
            "{revision:?} `{trigger}`: {grounded:?}"
        );
    }
}

#[test]
fn a_later_whole_occurrence_grounds_instead() {
    let text = "Acme acquired HARB\u{130} shares. Later Acme acquired Harbi outright.";
    let grounded = ground_chunk("c1", text, &space("acquired harbi"), &[]);
    assert_eq!(grounded.len(), 1, "{grounded:?}");
    let (start, end) = grounded[0].trigger_span;
    assert_eq!(&text[start..end], "acquired Harbi");
}

#[tokio::test]
async fn one_such_chunk_does_not_fail_the_batch() {
    let backend = NativeBackend::new();
    let chunks = [
        chunk("turkish", "Acme acquired HARB\u{130} last year."),
        chunk("plain", "Acme acquired Harbi in 2024."),
    ];
    let grounded = ingest_chunks(&backend, "deals", &space("acquired harbi"), &chunks, &[])
        .await
        .expect("the batch is ingested");
    assert_eq!(grounded, 1);
}

#[test]
fn an_evidence_excerpt_is_cut_around_the_match_in_the_original_text() {
    // Each U+0130 is two bytes in the text and three folded, so a folded
    // offset used as an original one lands 600 bytes past the match.
    let text = format!(
        "{} Acme acquired Harbi outright.{}",
        "\u{130}".repeat(600),
        " Filler.".repeat(100)
    );
    let chunks = [chunk("c1", &text)];
    let matches = cognigraph_construct::judge::evidence_matches(&chunks, "acquired harbi", 5);
    assert_eq!(matches.len(), 1);
    assert!(matches[0].1.contains("acquired Harbi"), "{}", matches[0].1);
    // At most 240 bytes either side of the match (less where a character
    // boundary is nearer).
    assert!(
        matches[0].1.len() <= "acquired Harbi".len() + 480,
        "{} bytes",
        matches[0].1.len()
    );
}

#[test]
fn a_match_beginning_inside_an_expansion_is_not_an_occurrence() {
    // The folded text has `i` and a combining dot for U+0130; a trigger that
    // starts with the dot would begin inside the character.
    let text = "Acme \u{130} acquired Harbi.";
    let grounded = ground_chunk("c1", text, &space("\u{307} acquired harbi"), &[]);
    for fact in &grounded {
        assert!(
            span_valid(text, &fact.trigger, fact.trigger_span),
            "span {:?} does not slice the text to `{}`",
            fact.trigger_span,
            fact.trigger
        );
    }
    assert!(grounded.is_empty(), "{grounded:?}");
}

#[test]
fn a_whole_match_beginning_at_a_multibyte_character_grounds() {
    let text = "Acme über-acquired Harbi last year.";
    let grounded = ground_chunk("c1", text, &space("über-acquired harbi"), &[]);
    assert_eq!(grounded.len(), 1, "{grounded:?}");
    let (start, end) = grounded[0].trigger_span;
    assert_eq!(&text[start..end], "über-acquired Harbi");
}
