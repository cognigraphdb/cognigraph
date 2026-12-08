//! Grounding revisions: which line breaks end a negation clause, and how a
//! heading, bullet or table line interacts with the sentence gate on the raw
//! and the prepared path. Revision 1 is pinned by governed receipts and must
//! keep its original behaviour; revision 2 is what live construction uses.
use super::*;
use crate::{
    Chunk, DerivationOptions, PreparationOptions, PreparationRevision, RawDocumentBytes,
    derive_fact_rows, prepare_documents,
};

fn supply_space(gate_source: bool) -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "s",
        "entities": [
            {"name": "Acme", "type": "org", "aliases": []},
            {"name": "DataCloud", "type": "product", "aliases": []},
            {"name": "Zeta Corp", "type": "org", "aliases": []},
            {"name": "Beta", "type": "org", "aliases": []}
        ],
        "relation_rules": [
            {"source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
             "when_any": ["supplies DataCloud", "supply DataCloud"]},
            {"source": "Zeta Corp", "relation": "ACQUIRED", "target": "Beta",
             "when_any": ["acquired Beta"],
             "require_in_sentence": if gate_source { vec!["source"] } else { Vec::<&str>::new() }}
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
fn a_blank_line_ends_a_negation_clause_under_revision_two_only() {
    let space = supply_space(false);
    for text in [
        "Not for external use\n\nAcme supplies DataCloud.",
        "Not for external use\r\n\r\nAcme supplies DataCloud.",
        "Not for external use\n  \t\nAcme supplies DataCloud.",
    ] {
        assert_eq!(
            relations(GroundingRevision::V2, text, &space),
            ["SUPPLIES"],
            "{text:?}"
        );
        assert!(
            relations(GroundingRevision::V1, text, &space).is_empty(),
            "revision 1 keeps the negation across the blank line: {text:?}"
        );
    }
}

#[test]
fn a_single_line_break_does_not_end_a_negation_clause() {
    let space = supply_space(false);
    // Hard-wrapped prose: the negation must still reach the next line.
    for revision in [GroundingRevision::V1, GroundingRevision::V2] {
        assert!(relations(revision, "Acme does not\nsupply DataCloud.", &space).is_empty());
        assert!(relations(revision, "Acme does not\r\nsupply DataCloud.", &space).is_empty());
        // The accepted gap: a negated bullet still suppresses the next line.
        assert!(
            relations(
                revision,
                "- Not for external use\n- Acme supplies DataCloud.",
                &space
            )
            .is_empty()
        );
    }
}

#[test]
fn live_grounding_and_affirmation_keep_the_blank_line_rule() {
    let space = supply_space(false);
    let text = "Not for external use\n\nAcme supplies DataCloud.";
    assert_ne!(GroundingRevision::default(), GroundingRevision::V1);
    assert_eq!(ground_chunk("c", text, &space, &[]).len(), 1);
    assert!(affirms_phrase(text, "supplies DataCloud"));
    assert!(!affirms_phrase(
        "Acme does not\nsupply DataCloud.",
        "supply DataCloud"
    ));
}

#[test]
fn a_heading_bullet_or_table_line_does_not_satisfy_a_raw_path_gate() {
    let space = supply_space(true);
    for text in [
        "Competitors: Zeta Corp\n\nThe company acquired Beta.",
        "Competitors: Zeta Corp\nThe company acquired Beta.",
        "- Zeta Corp\n- The company acquired Beta.",
        "Buyer | Zeta Corp\nDeal | The company acquired Beta",
    ] {
        for revision in [GroundingRevision::V1, GroundingRevision::V2] {
            assert!(
                relations(revision, text, &space).is_empty(),
                "{revision:?} {text:?}"
            );
        }
    }
    assert_eq!(
        relations(GroundingRevision::V2, "Zeta Corp acquired Beta.", &space),
        ["ACQUIRED"]
    );
}

fn options(revision: PreparationRevision) -> PreparationOptions {
    PreparationOptions {
        max_document_count: 8,
        max_document_bytes: 4096,
        max_total_document_bytes: 8192,
        max_normalized_document_bytes: 8192,
        max_total_normalized_bytes: 16384,
        max_chunk_bytes: 512,
        max_chunk_count: 64,
        max_total_prepared_bytes: 16384,
        yield_every_documents: 1,
        revision,
    }
}

async fn prepared_text(revision: PreparationRevision, raw: &str) -> String {
    let chunks = prepare_documents(
        &[RawDocumentBytes {
            id: "doc".into(),
            title: String::new(),
            bytes: raw.as_bytes().to_vec(),
        }],
        options(revision),
    )
    .await
    .unwrap();
    assert_eq!(chunks.len(), 1);
    chunks.into_iter().next().unwrap().text
}

#[tokio::test]
async fn a_heading_bullet_or_table_line_does_not_satisfy_a_prepared_path_gate() {
    let space = supply_space(true);
    for raw in [
        "Competitors: Zeta Corp\r\n\r\nThe company acquired Beta.",
        "Competitors: Zeta Corp\nThe company acquired Beta.",
        "- Zeta Corp\n- The company acquired Beta.",
        "Buyer\tZeta Corp\nDeal\tThe company acquired Beta",
    ] {
        let line_aware = prepared_text(PreparationRevision::V2, raw).await;
        assert!(
            relations(GroundingRevision::V2, &line_aware, &space).is_empty(),
            "{line_aware:?}"
        );
        // Revision 1 joins the heading to the sentence, which is the defect
        // the new revision exists to close; its output stays pinned.
        let joined = prepared_text(PreparationRevision::V1, raw).await;
        assert!(!joined.contains('\n'));
        assert_eq!(
            relations(GroundingRevision::V1, &joined, &space),
            ["ACQUIRED"]
        );
    }
}

#[tokio::test]
async fn a_negated_heading_does_not_suppress_the_next_paragraph_on_the_prepared_path() {
    let space = supply_space(false);
    let raw = "Not for external use\n\nAcme supplies DataCloud.";
    let line_aware = prepared_text(PreparationRevision::V2, raw).await;
    assert_eq!(
        line_aware,
        "Not for external use\n\nAcme supplies DataCloud."
    );
    assert_eq!(
        relations(GroundingRevision::V2, &line_aware, &space),
        ["SUPPLIES"]
    );
    let joined = prepared_text(PreparationRevision::V1, raw).await;
    assert!(relations(GroundingRevision::V1, &joined, &space).is_empty());
}

#[tokio::test]
async fn derivation_grounds_with_the_requested_revision() {
    let space = supply_space(false);
    let chunks = [Chunk {
        id: "c".into(),
        title: String::new(),
        text: "Not for external use\n\nAcme supplies DataCloud.".into(),
    }];
    let derive = |grounding| {
        derive_fact_rows(
            &chunks,
            &space,
            &[],
            DerivationOptions {
                max_fact_count: 8,
                yield_every_chunks: 1,
                grounding,
            },
        )
    };
    assert!(derive(GroundingRevision::V1).await.unwrap().is_empty());
    let rows = derive(GroundingRevision::V2).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].relation, "SUPPLIES");
}
