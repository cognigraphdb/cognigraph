//! Merging per-document drafts: entities by name and rules by triple, found
//! by key, with repeats inside one document merged like repeats across
//! documents.

use cognigraph_construct::{
    EntityDef, RelationRule, SpaceType, empty_per_document_draft, merge_drafted,
};
use serde_json::json;

fn entity(name: &str, kind: &str, aliases: &[&str]) -> EntityDef {
    EntityDef {
        name: name.into(),
        entity_type: kind.into(),
        aliases: aliases.iter().map(|a| a.to_string()).collect(),
    }
}

fn rule(source: &str, relation: &str, target: &str, triggers: &[&str]) -> RelationRule {
    serde_json::from_value(json!({
        "source": source, "relation": relation, "target": target, "when_any": triggers,
    }))
    .unwrap()
}

fn document(entities: Vec<EntityDef>, rules: Vec<RelationRule>) -> SpaceType {
    SpaceType {
        entities,
        relation_rules: rules,
        ..empty_per_document_draft("labels")
    }
}

#[test]
fn repeats_within_and_across_documents_merge_into_the_first_seen_entry() {
    let mut space = empty_per_document_draft("labels");
    let mut skips = Vec::new();
    merge_drafted(
        &mut space,
        document(
            vec![
                entity("Acme", "org", &["Acme Inc"]),
                entity("DataCloud", "product", &[]),
                entity("Acme", "org", &["ACME"]),
            ],
            vec![
                rule("Acme", "SUPPLIES", "DataCloud", &["supplies"]),
                rule("Acme", "SUPPLIES", "DataCloud", &["ships"]),
            ],
        ),
        &mut skips,
    );
    merge_drafted(
        &mut space,
        document(
            vec![
                entity("Nimbus", "org", &[]),
                entity("Acme", "company", &["Acme Inc", "Acme Corp"]),
            ],
            vec![
                rule("Nimbus", "HOSTS", "DataCloud", &["hosts"]),
                rule("Acme", "SUPPLIES", "DataCloud", &["supplies", "delivers"]),
            ],
        ),
        &mut skips,
    );

    let entities: Vec<(&str, &str, Vec<&str>)> = space
        .entities
        .iter()
        .map(|e| {
            (
                e.name.as_str(),
                e.entity_type.as_str(),
                e.aliases.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        entities,
        vec![
            ("Acme", "org", vec!["Acme Inc", "ACME", "Acme Corp"]),
            ("DataCloud", "product", vec![]),
            ("Nimbus", "org", vec![]),
        ]
    );
    let rules: Vec<(&str, &str, &str, Vec<&str>)> = space
        .relation_rules
        .iter()
        .map(|r| {
            (
                r.source.as_str(),
                r.relation.as_str(),
                r.target.as_str(),
                r.when_any.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        rules,
        vec![
            (
                "Acme",
                "SUPPLIES",
                "DataCloud",
                vec!["supplies", "ships", "delivers"]
            ),
            ("Nimbus", "HOSTS", "DataCloud", vec!["hosts"]),
        ]
    );
    assert_eq!(skips.len(), 1, "{skips:?}");
    assert!(skips[0].contains("`org` and `company`"), "{skips:?}");
}
