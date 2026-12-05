//! What grounding derives per run, per chunk and per phrase: each chunk is
//! folded and negation-indexed at most once however many rules, triggers and
//! gate variants are checked against it, and entity surfaces are folded once
//! per run, only for what needs them.

use super::cost;
use crate::{
    Chunk, EndpointRef, EntityDef, GroundingPlan, GroundingRevision, MentionMatcher, PreparedText,
    RelationRule, SpaceType, advise_gates, finalize_draft,
};

fn entity(name: &str, aliases: &[&str]) -> EntityDef {
    EntityDef {
        name: name.into(),
        entity_type: "substance".into(),
        aliases: aliases.iter().map(|a| a.to_string()).collect(),
    }
}

fn rule(source: &str, target: &str, triggers: &[String], gate: Vec<EndpointRef>) -> RelationRule {
    RelationRule {
        source: source.into(),
        relation: "TREATS".into(),
        target: target.into(),
        when_any: triggers.to_vec(),
        require_in_sentence: gate,
        trigger_provenance: Default::default(),
    }
}

fn space(entities: Vec<EntityDef>, relation_rules: Vec<RelationRule>) -> SpaceType {
    SpaceType {
        id: "cost".into(),
        name: "cost".into(),
        version: 1,
        description: String::new(),
        entities,
        relation_rules,
    }
}

fn chunk(id: String, text: String) -> Chunk {
    Chunk {
        id,
        title: String::new(),
        text,
    }
}

/// Six documents of four chunks. Document `d` names `Drug{d}` and affirms its
/// own triggers `v{d}a` and `v{d}b`; every document carries the boilerplate
/// `call the hotline`; document `d+1` negates `v{d}c` and document `d+2`
/// affirms `v{d}d`.
fn draft_corpus() -> (SpaceType, Vec<Vec<Chunk>>) {
    let n = 6;
    let triggers = |d: usize| -> Vec<String> {
        ["a", "b", "c", "d"]
            .iter()
            .map(|t| format!("v{d}{t}"))
            .chain(["call the hotline".to_string()])
            .collect()
    };
    let rules = (0..n)
        .map(|d| {
            rule(
                &format!("Drug{d}"),
                &format!("Disease{d}"),
                &triggers(d),
                vec![],
            )
        })
        .collect();
    let entities = (0..n)
        .flat_map(|d| {
            [
                entity(&format!("Drug{d}"), &[]),
                entity(&format!("Disease{d}"), &[]),
            ]
        })
        .collect();
    let documents = (0..n)
        .map(|d| {
            (0..4)
                .map(|c| {
                    let previous = (d + n - 1) % n;
                    let before = (d + n - 2) % n;
                    chunk(
                        format!("d{d}c{c}"),
                        format!(
                            "Drug{d} v{d}a Disease{d}; v{d}b. Never v{previous}c here. \
                             Then v{before}d. Please call the hotline."
                        ),
                    )
                })
                .collect()
        })
        .collect();
    (space(entities, rules), documents)
}

#[test]
fn the_draft_final_pass_folds_and_indexes_each_chunk_once() {
    let (mut draft, documents) = draft_corpus();
    let chunks: usize = documents.iter().map(Vec::len).sum();
    let mut skips = Vec::new();
    cost::reset();
    finalize_draft(&mut draft, &documents, &mut skips);
    let spent = cost::read();
    assert!(
        spent.text_folds <= chunks,
        "{} folds for {chunks} chunks",
        spent.text_folds
    );
    assert!(
        spent.negation_indexes <= chunks,
        "{} negation indexes for {chunks} chunks",
        spent.negation_indexes
    );
    // The outcome is the specificity check's: boilerplate and the trigger a
    // foreign document affirms go; one a foreign document negates stays.
    for (d, rule) in draft.relation_rules.iter().enumerate() {
        assert_eq!(
            rule.when_any,
            [format!("v{d}a"), format!("v{d}b"), format!("v{d}c")]
        );
    }
}

fn advised_corpus(chunks: usize) -> (SpaceType, Vec<Chunk>) {
    let config = space(
        vec![
            entity("Aspirin", &["ASA", "acetylsalicylic acid"]),
            entity("Headache", &["cephalalgia"]),
            entity("Ibuprofen", &[]),
        ],
        vec![
            rule(
                "Aspirin",
                "Headache",
                &["relieves".into(), "{source} for {target}".into()],
                vec![],
            ),
            rule("Ibuprofen", "Headache", &["eases".into()], vec![]),
        ],
    );
    let corpus = (0..chunks)
        .map(|i| {
            chunk(
                format!("c{i}"),
                format!("ASA relieves cephalalgia. Ibuprofen does not ease it; Aspirin for Headache {i}."),
            )
        })
        .collect();
    (config, corpus)
}

#[test]
fn gate_advice_folds_each_chunk_once_and_surfaces_once_per_variant() {
    let mut surface_folds = Vec::new();
    for chunks in [10, 40] {
        let (config, corpus) = advised_corpus(chunks);
        cost::reset();
        let report = advise_gates(&config, &[], &corpus);
        let spent = cost::read();
        assert!(!report.rules.is_empty());
        assert!(
            spent.text_folds <= chunks,
            "{} folds for {chunks} chunks",
            spent.text_folds
        );
        assert!(spent.negation_indexes <= chunks);
        surface_folds.push(spent.surface_folds);
    }
    assert_eq!(
        surface_folds[0], surface_folds[1],
        "surface folds grew with the corpus: {surface_folds:?}"
    );
}

#[test]
fn a_plan_folds_surfaces_only_for_gated_endpoints() {
    let entities = vec![
        entity("Aspirin", &["ASA", "acetylsalicylic acid"]),
        entity("Headache", &["cephalalgia"]),
    ];
    let texts: Vec<String> = (0..25)
        .map(|i| format!("ASA relieves cephalalgia {i}."))
        .collect();

    let plain = space(
        entities.clone(),
        vec![rule("Aspirin", "Headache", &["relieves".into()], vec![])],
    );
    cost::reset();
    let plan = GroundingPlan::new(GroundingRevision::V2, &plain, &[]);
    let grounded: usize = texts
        .iter()
        .map(|text| plan.ground("c", &PreparedText::new(text)).len())
        .sum();
    assert_eq!(grounded, 25);
    assert_eq!(cost::read().surface_folds, 0, "no rule needs a surface");
    assert_eq!(cost::read().text_folds, 25);

    // A template trigger matches surfaces as written: still no fold.
    let template = space(
        entities.clone(),
        vec![rule(
            "Aspirin",
            "Headache",
            &["{source} relieves".into()],
            vec![],
        )],
    );
    cost::reset();
    let plan = GroundingPlan::new(GroundingRevision::V2, &template, &[]);
    for text in &texts {
        assert_eq!(plan.ground("c", &PreparedText::new(text)).len(), 1);
    }
    assert_eq!(cost::read().surface_folds, 0);

    // A source gate folds the source's three surfaces, once for every chunk.
    let gated = space(
        entities.clone(),
        vec![rule(
            "Aspirin",
            "Headache",
            &["relieves".into()],
            vec![EndpointRef::Source],
        )],
    );
    cost::reset();
    let plan = GroundingPlan::new(GroundingRevision::V2, &gated, &[]);
    for text in &texts {
        assert_eq!(plan.ground("c", &PreparedText::new(text)).len(), 1);
    }
    assert_eq!(cost::read().surface_folds, 3);

    // Mentions fold every surface once, for every chunk.
    cost::reset();
    let matcher = MentionMatcher::new(&entities);
    for text in &texts {
        assert_eq!(matcher.mentioned(&PreparedText::new(text)).len(), 2);
    }
    assert_eq!(cost::read().surface_folds, 5);
}

#[test]
fn a_phrase_the_text_lacks_builds_no_negation_index() {
    cost::reset();
    let text = PreparedText::new("Aspirin is not for children, but it relieves pain.");
    assert!(!text.affirms("ibuprofen"));
    assert_eq!(cost::read().negation_indexes, 0);
    assert!(!text.affirms("for children"));
    assert!(text.affirms("RELIEVES"));
    assert!(text.affirms("pain"));
    assert_eq!(cost::read().negation_indexes, 1, "built once, reused");
    assert_eq!(cost::read().text_folds, 1);
}

#[test]
fn one_prepared_text_keeps_each_revisions_clauses_apart() {
    let config = space(
        vec![entity("Acme", &[]), entity("DataCloud", &[])],
        vec![rule(
            "Acme",
            "DataCloud",
            &["supplies datacloud".into()],
            vec![],
        )],
    );
    cost::reset();
    let text = PreparedText::new("Not for external use\n\nAcme supplies DataCloud.");
    let v1 = GroundingPlan::new(GroundingRevision::V1, &config, &[]);
    let v2 = GroundingPlan::new(GroundingRevision::V2, &config, &[]);
    // Either order: the first revision's index must not answer for the other.
    assert!(v1.ground("c", &text).is_empty());
    assert_eq!(v2.ground("c", &text).len(), 1);
    let text = PreparedText::new("Not for external use\n\nAcme supplies DataCloud.");
    assert_eq!(v2.ground("c", &text).len(), 1);
    assert!(v1.ground("c", &text).is_empty());
    assert_eq!(
        cost::read().negation_indexes,
        4,
        "one per revision per text"
    );
}
