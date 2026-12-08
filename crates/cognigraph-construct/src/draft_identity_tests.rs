//! Draft canonicalization merges entities only when their names are equal up
//! to case and whitespace, keeping the dropped spelling as an alias. Distinct
//! names that share a graph key are not merged: the later one is dropped for
//! review, with the rules that name it.
use super::*;

fn entity(name: &str, entity_type: &str) -> EntityDef {
    EntityDef {
        name: name.into(),
        entity_type: entity_type.into(),
        aliases: Vec::new(),
    }
}

fn rule(source: &str, relation: &str, target: &str, trigger: &str) -> RelationRule {
    RelationRule {
        source: source.into(),
        relation: relation.into(),
        target: target.into(),
        when_any: vec![trigger.into()],
        require_in_sentence: Vec::new(),
        trigger_provenance: Default::default(),
    }
}

#[test]
fn a_merged_spelling_stays_a_surface_of_the_keeper() {
    let mut space = SpaceType {
        entities: vec![
            entity("Epinephrine", "drug"),
            entity("epinephrine", "drug"),
            entity("Acme Corp", "org"),
            entity("Acme  Corp", "org"),
            EntityDef {
                aliases: vec!["tylenol".into()],
                ..entity("Tylenol", "drug")
            },
            entity("tylenol", "drug"),
        ],
        ..empty_per_document_draft("labels")
    };
    let mut skips = Vec::new();
    finalize_draft(&mut space, &[], &mut skips);
    let by_name = |name: &str| space.entities.iter().find(|e| e.name == name).unwrap();
    assert_eq!(space.entities.len(), 3, "{:?}", space.entities);
    assert_eq!(
        by_name("Tylenol").aliases,
        ["tylenol"],
        "no duplicate alias"
    );
    assert_eq!(by_name("Epinephrine").aliases, ["epinephrine"]);
    assert_eq!(by_name("Acme Corp").aliases, ["Acme  Corp"]);
}

#[test]
fn distinct_names_sharing_a_key_are_not_merged() {
    let mut space = SpaceType {
        entities: vec![
            entity("Alpha-1", "protein"),
            entity("Alpha 1", "protein"),
            entity("\u{3b1}-synuclein", "protein"),
            entity("\u{3b2}-synuclein", "protein"),
            entity("C++", "language"),
            entity("C#", "language"),
            entity("Receptor", "protein"),
        ],
        relation_rules: vec![
            rule("Alpha-1", "BINDS", "Receptor", "alpha-1 binds the receptor"),
            rule("Alpha 1", "BINDS", "Receptor", "alpha 1 binds the receptor"),
            rule(
                "\u{3b2}-synuclein",
                "BINDS",
                "Receptor",
                "binds the receptor",
            ),
        ],
        ..empty_per_document_draft("labels")
    };
    let mut skips = Vec::new();
    finalize_draft(&mut space, &[], &mut skips);
    let names: Vec<&str> = space.entities.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["Alpha-1", "\u{3b1}-synuclein", "C++", "Receptor"]);
    assert!(space.entities.iter().all(|e| e.aliases.is_empty()));
    assert_eq!(space.relation_rules.len(), 1, "{:?}", space.relation_rules);
    assert_eq!(space.relation_rules[0].source, "Alpha-1");
    assert_eq!(
        space.relation_rules[0].when_any,
        ["alpha-1 binds the receptor"]
    );
    let joined = skips.join("\n");
    for dropped in ["Alpha 1", "\u{3b2}-synuclein", "C#"] {
        assert!(
            joined.contains(&format!("entity `{dropped}` dropped")),
            "{dropped}: {joined}"
        );
    }
    assert!(
        joined.contains("rule `Alpha 1 --BINDS--> Receptor` dropped"),
        "{joined}"
    );
    assert!(!joined.contains("merged into"), "{joined}");
}
