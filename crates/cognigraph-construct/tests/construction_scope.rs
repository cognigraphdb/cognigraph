//! Re-ingesting a chunk replaces only what the same construction wrote there.
//! Rule ingestion owns the rule-grounded facts; a directed run owns the
//! directed facts of its taxonomy's relations. While the chunk text is
//! unchanged, the other construction's facts and mentions stay. When the text
//! changes, every occurrence of the chunk is retracted, because its evidence
//! spans no longer index the stored text.

use async_trait::async_trait;
use cognigraph_construct::ingest::{FACT_SEMANTICS_COLLECTION, ingest_chunks_grounded_by};
use cognigraph_construct::{
    Chunk, DirectedRelation, EntityDef, Fact, GroundedFact, RelationRule, SpaceType,
    directed_ingest, ingest_chunks,
};
use cognigraph_core::GraphBackend;
use cognigraph_embeddings::completion::CompletionProvider;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

const SPACE: &str = "scope";

fn relation(name: &str, phrase: &str) -> DirectedRelation {
    DirectedRelation {
        relation: name.into(),
        description: format!("The source {phrase} the target."),
        require_in_sentence: vec![phrase.into()],
    }
}

fn chunk(text: &str) -> Chunk {
    Chunk {
        id: "c1".into(),
        title: "test".into(),
        text: text.into(),
    }
}

fn rule_space(entities: &[&str]) -> SpaceType {
    SpaceType {
        id: SPACE.into(),
        name: SPACE.into(),
        version: 1,
        description: String::new(),
        entities: entities
            .iter()
            .map(|name| EntityDef {
                name: (*name).into(),
                entity_type: "test".into(),
                aliases: Vec::new(),
            })
            .collect(),
        relation_rules: vec![RelationRule {
            source: "Alpha".into(),
            relation: "LINKS".into(),
            target: "Beta".into(),
            when_any: vec!["alpha links beta".into()],
            require_in_sentence: Vec::new(),
            trigger_provenance: Default::default(),
        }],
    }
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

/// A model answer nominating `(source, relation, target)` with `evidence`.
fn nominate(facts: &[(&str, &str, &str, &str)]) -> Canned {
    Canned(
        json!({"facts": facts.iter().map(|(source, relation, target, evidence)| json!({
        "source": source, "source_type": "test",
        "target": target, "target_type": "test",
        "relation": relation, "evidence": evidence, "chunk_id": "c1",
    })).collect::<Vec<_>>()}),
    )
}

async fn directed(
    backend: &NativeBackend,
    taxonomy: &[DirectedRelation],
    text: &str,
    facts: &[(&str, &str, &str, &str)],
) -> usize {
    directed_ingest(backend, SPACE, taxonomy, &[chunk(text)], &nominate(facts))
        .await
        .unwrap()
        .facts_grounded
}

/// `(source, relation, target)` of every stored fact, sorted.
async fn facts(backend: &NativeBackend) -> Vec<(String, String, String)> {
    let mut rows: Vec<_> = backend
        .list_documents("facts", None, None)
        .await
        .unwrap()
        .iter()
        .map(|row| {
            let end = |field: &str| {
                row[field]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("entities/")
                    .to_string()
            };
            (
                end("_from"),
                row["relation_type"].as_str().unwrap().to_string(),
                end("_to"),
            )
        })
        .collect();
    rows.sort();
    rows
}

fn triple(source: &str, relation: &str, target: &str) -> (String, String, String) {
    (
        source.to_lowercase(),
        relation.into(),
        target.to_lowercase(),
    )
}

/// The entity key of every stored mention, sorted.
async fn mentions(backend: &NativeBackend) -> Vec<String> {
    let mut rows: Vec<String> = backend
        .list_documents("mentions", None, None)
        .await
        .unwrap()
        .iter()
        .map(|row| {
            row["_to"]
                .as_str()
                .unwrap()
                .trim_start_matches("entities/")
                .to_string()
        })
        .collect();
    rows.sort();
    rows
}

#[tokio::test]
async fn a_second_taxonomy_over_the_same_chunk_keeps_the_first_taxonomys_facts() {
    let backend = NativeBackend::new();
    let text = "Acme owns Beta. Acme employs Carl.";
    let owns = [relation("OWNS", "owns")];
    let employs = [relation("EMPLOYS", "employs")];

    let first = directed(
        &backend,
        &owns,
        text,
        &[("Acme", "OWNS", "Beta", "Acme owns Beta")],
    )
    .await;
    let second = directed(
        &backend,
        &employs,
        text,
        &[("Acme", "EMPLOYS", "Carl", "Acme employs Carl")],
    )
    .await;
    assert_eq!((first, second), (1, 1));
    assert_eq!(
        facts(&backend).await,
        vec![
            triple("Acme", "EMPLOYS", "Carl"),
            triple("Acme", "OWNS", "Beta")
        ]
    );

    // Re-running one taxonomy still replaces that taxonomy's relations.
    assert_eq!(directed(&backend, &owns, text, &[]).await, 0);
    assert_eq!(
        facts(&backend).await,
        vec![triple("Acme", "EMPLOYS", "Carl")]
    );
    assert_eq!(mentions(&backend).await, vec!["acme", "carl"]);
}

#[tokio::test]
async fn a_directed_run_over_a_rule_ingested_chunk_keeps_the_rule_facts_and_mentions() {
    let backend = NativeBackend::new();
    let text = "Alpha links beta. Alpha owns Gamma.";
    let ontology = rule_space(&["Alpha", "Beta"]);
    assert_eq!(
        ingest_chunks(&backend, SPACE, &ontology, &[chunk(text)], &[])
            .await
            .unwrap(),
        1
    );

    let owns = [relation("OWNS", "owns")];
    let grounded = directed(
        &backend,
        &owns,
        text,
        &[("Alpha", "OWNS", "Gamma", "Alpha owns Gamma")],
    )
    .await;
    assert_eq!(grounded, 1);
    assert_eq!(
        facts(&backend).await,
        vec![
            triple("Alpha", "LINKS", "Beta"),
            triple("Alpha", "OWNS", "Gamma")
        ]
    );
    assert_eq!(mentions(&backend).await, vec!["alpha", "beta", "gamma"]);

    // A later rule ingest of the same text keeps the directed fact.
    ingest_chunks(&backend, SPACE, &ontology, &[chunk(text)], &[])
        .await
        .unwrap();
    assert_eq!(
        facts(&backend).await,
        vec![
            triple("Alpha", "LINKS", "Beta"),
            triple("Alpha", "OWNS", "Gamma")
        ]
    );
    assert_eq!(mentions(&backend).await, vec!["alpha", "beta", "gamma"]);
}

#[tokio::test]
async fn each_construction_reconciles_only_the_mentions_it_wrote() {
    let backend = NativeBackend::new();
    let text = "Alpha links beta. Alpha owns Gamma.";
    ingest_chunks(
        &backend,
        SPACE,
        &rule_space(&["Alpha", "Beta"]),
        &[chunk(text)],
        &[],
    )
    .await
    .unwrap();
    let owns = [relation("OWNS", "owns")];
    directed(
        &backend,
        &owns,
        text,
        &[("Alpha", "OWNS", "Gamma", "Alpha owns Gamma")],
    )
    .await;

    assert_eq!(
        owners(&backend, "alpha").await,
        json!(["directed", "rules"])
    );
    assert_eq!(
        owners(&backend, "beta").await,
        Value::Null,
        "rule-only rows keep their shape"
    );
    assert_eq!(owners(&backend, "gamma").await, json!(["directed"]));

    // The ontology drops Beta and its rule: the rule mention and rule fact
    // go, the directed mentions stay.
    let mut reduced = rule_space(&["Alpha"]);
    reduced.relation_rules.clear();
    ingest_chunks(&backend, SPACE, &reduced, &[chunk(text)], &[])
        .await
        .unwrap();
    assert_eq!(mentions(&backend).await, vec!["alpha", "gamma"]);
    assert_eq!(
        facts(&backend).await,
        vec![triple("Alpha", "OWNS", "Gamma")]
    );

    // The directed run now grounds nothing: its own mention of Gamma goes,
    // the rule mention of Alpha (also directed) stays.
    directed(&backend, &owns, text, &[]).await;
    assert_eq!(mentions(&backend).await, vec!["alpha"]);
    assert!(facts(&backend).await.is_empty());
}

#[tokio::test]
async fn changed_text_retracts_the_occurrences_of_every_construction() {
    let backend = NativeBackend::new();
    let text = "Alpha links beta. Alpha owns Gamma.";
    let ontology = rule_space(&["Alpha", "Beta"]);
    ingest_chunks(&backend, SPACE, &ontology, &[chunk(text)], &[])
        .await
        .unwrap();
    let owns = [relation("OWNS", "owns")];
    directed(
        &backend,
        &owns,
        text,
        &[("Alpha", "OWNS", "Gamma", "Alpha owns Gamma")],
    )
    .await;

    // The directed fact's span indexed the old text; it cannot survive it.
    ingest_chunks(
        &backend,
        SPACE,
        &ontology,
        &[chunk("Alpha links beta. Gamma rests.")],
        &[],
    )
    .await
    .unwrap();
    assert_eq!(
        facts(&backend).await,
        vec![triple("Alpha", "LINKS", "Beta")]
    );
    assert_eq!(mentions(&backend).await, vec!["alpha", "beta"]);
    assert!(
        backend
            .list_documents(FACT_SEMANTICS_COLLECTION, None, None)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn an_occurrence_another_construction_already_holds_is_left_as_it_is() {
    let backend = NativeBackend::new();
    let text = "Alpha links beta.";
    ingest_chunks(
        &backend,
        SPACE,
        &rule_space(&["Alpha", "Beta"]),
        &[chunk(text)],
        &[],
    )
    .await
    .unwrap();
    let before = backend.list_documents("facts", None, None).await.unwrap();

    // Same endpoints, relation and trigger span: the same occurrence key.
    let links = [relation("LINKS", "links")];
    let outcome = directed_ingest(
        &backend,
        SPACE,
        &links,
        &[chunk(text)],
        &nominate(&[("Alpha", "LINKS", "Beta", "Alpha links beta")]),
    )
    .await
    .unwrap();
    assert!(
        outcome.skips.is_empty(),
        "the proposal passed every gate: {:?}",
        outcome.skips
    );
    assert_eq!(outcome.facts_grounded, 0, "nothing new was written");
    let after = backend.list_documents("facts", None, None).await.unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["_key"], before[0]["_key"]);
    assert_eq!(after[0]["reviewed_by"], before[0]["reviewed_by"]);
}

#[tokio::test]
async fn a_reviewer_name_that_looks_directed_does_not_make_a_rule_fact_directed() {
    let backend = NativeBackend::new();
    let text = "Alpha links beta. Alpha owns Gamma.";
    let ontology = rule_space(&["Alpha", "Beta"]);
    // A rule fact accepted by a reviewer whose name starts like a directed
    // attribution but carries no directed policy.
    let reviewed = GroundedFact {
        fact: Fact {
            source: "Alpha".into(),
            relation: "OWNS".into(),
            target: "Beta".into(),
        },
        trigger: "Alpha links beta".into(),
        chunk_id: "c1".into(),
        licensed_by_neuron: Some("n1".into()),
        reviewed_by: Some("directed:alice".into()),
        trigger_span: (0, 16),
    };
    ingest_chunks_grounded_by(&backend, SPACE, &ontology, &[chunk(text)], &|_| {
        vec![reviewed.clone()]
    })
    .await
    .unwrap();
    // "Alpha links beta." never says "owns": the rule fact is flagged.
    assert_eq!(semantics(&backend).await, 1);

    let owns = [relation("OWNS", "owns")];
    directed(
        &backend,
        &owns,
        text,
        &[("Alpha", "OWNS", "Gamma", "Alpha owns Gamma")],
    )
    .await;
    assert_eq!(
        facts(&backend).await,
        vec![
            triple("Alpha", "OWNS", "Beta"),
            triple("Alpha", "OWNS", "Gamma")
        ]
    );
    assert_eq!(
        semantics(&backend).await,
        1,
        "the kept fact's review row stays"
    );
}

async fn semantics(backend: &NativeBackend) -> usize {
    backend
        .list_documents(FACT_SEMANTICS_COLLECTION, None, None)
        .await
        .unwrap()
        .len()
}

/// The stored owner field of the mention of `entity`.
async fn owners(backend: &NativeBackend, entity: &str) -> Value {
    backend
        .list_documents("mentions", None, None)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row["_to"] == format!("entities/{entity}"))
        .map(|row| row.get("constructions").cloned().unwrap_or(Value::Null))
        .unwrap()
}
