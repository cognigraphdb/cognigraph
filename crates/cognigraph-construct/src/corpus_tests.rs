//! Proposal and judging fold each chunk of a run once, and the evidence
//! search keeps to the requested space.

use std::sync::Mutex;

use super::*;
use crate::judge::judge_neuron_in;
use crate::propose::{propose_neurons_report, propose_neurons_via_backend};
use crate::types::{Fact, Neuron, SpaceType};
use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_embeddings::completion::CompletionProvider;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

/// Answers each call with the next scripted value and records the prompt.
struct Script {
    answers: Mutex<Vec<Value>>,
    prompts: Mutex<Vec<String>>,
}

impl Script {
    fn new(answers: Vec<Value>) -> Self {
        Self {
            answers: Mutex::new(answers),
            prompts: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl CompletionProvider for Script {
    async fn complete_json(
        &self,
        _system: &str,
        user: &str,
        _schema: &Value,
    ) -> anyhow::Result<Value> {
        self.prompts.lock().unwrap().push(user.to_string());
        Ok(self.answers.lock().unwrap().remove(0))
    }
    fn model_name(&self) -> &str {
        "script"
    }
}

fn space() -> SpaceType {
    serde_json::from_value(json!({
        "id": "s1",
        "entities": [
            {"name": "Acme", "type": "org", "aliases": []},
            {"name": "DataCloud", "type": "product", "aliases": []},
            {"name": "Nimbus", "type": "org", "aliases": []},
        ],
        "relation_rules": [
            {"source": "Acme", "relation": "SUPPLIES", "target": "DataCloud", "when_any": ["sells"]},
            {"source": "Nimbus", "relation": "HOSTS", "target": "DataCloud", "when_any": ["runs"]},
        ],
    }))
    .unwrap()
}

fn chunk(id: &str, text: &str) -> Chunk {
    Chunk {
        id: id.into(),
        title: String::new(),
        text: text.into(),
    }
}

fn hint(source: &str, relation: &str, target: &str, triggers: &[&str]) -> Value {
    json!({
        "id": format!("{source}-{relation}"), "type": "relation_hint", "confidence": 0.9,
        "rationale": "test", "source": source, "relation": relation, "target": target,
        "triggers": triggers, "evidence": ["quoted"],
    })
}

fn gaps() -> Vec<Fact> {
    vec![
        Fact::parse("Acme --SUPPLIES--> DataCloud").unwrap(),
        Fact::parse("Nimbus --HOSTS--> DataCloud").unwrap(),
    ]
}

#[tokio::test]
async fn a_proposal_run_folds_each_chunk_once() {
    let chunks = vec![
        chunk("c1", "Acme supplies DataCloud to banks."),
        chunk("c2", "Nimbus hosts DataCloud in Lisbon."),
        chunk("c3", "DataCloud grew."),
        chunk("c4", "Unrelated text."),
    ];
    // The first gap's first answer is paraphrased, so it is retried.
    let provider = Script::new(vec![
        hint("Acme", "SUPPLIES", "DataCloud", &["provides datacloud"]),
        hint("Acme", "SUPPLIES", "DataCloud", &["supplies datacloud"]),
        hint(
            "Nimbus",
            "HOSTS",
            "DataCloud",
            &["hosts datacloud", "in lisbon"],
        ),
    ]);
    reset_folds();
    let report = propose_neurons_report(&provider, &space(), &gaps(), &chunks)
        .await
        .unwrap();
    assert_eq!(report.set.neurons.len(), 2, "{:?}", report.skipped);
    assert_eq!(folds(), chunks.len());
}

#[tokio::test]
async fn judging_several_neurons_folds_each_chunk_once() {
    let chunks = vec![
        chunk("c1", "Acme supplies DataCloud to banks."),
        chunk("c2", "Nimbus hosts DataCloud in Lisbon."),
        chunk("c3", "DataCloud grew."),
    ];
    let neuron = |triggers: &[&str]| Neuron {
        id: "n".into(),
        source: "Acme".into(),
        relation: "SUPPLIES".into(),
        target: "DataCloud".into(),
        triggers: triggers.iter().map(|t| t.to_string()).collect(),
        ..Neuron::default()
    };
    // A malformed screen ends each judgement after the evidence is gathered.
    let provider = Script::new(vec![json!({}), json!({})]);
    reset_folds();
    let corpus = FoldedCorpus::new(&chunks);
    for triggers in [
        &["supplies datacloud", "to banks"][..],
        &["grew", "absent phrase"][..],
    ] {
        let verdict = judge_neuron_in(&provider, &neuron(triggers), &corpus)
            .await
            .unwrap();
        assert_eq!(verdict.verdict, "needs_human");
    }
    assert_eq!(folds(), chunks.len());
    let prompts = provider.prompts.lock().unwrap();
    assert!(
        prompts[0].contains("Acme supplies DataCloud to banks."),
        "{}",
        prompts[0]
    );
    assert!(prompts[1].contains("NONE"), "{}", prompts[1]);
}

async fn chunks_in(backend: &NativeBackend, space_id: &str, texts: &[&str]) {
    backend
        .ensure_collection("chunks", CollectionType::Document)
        .await
        .unwrap();
    for (index, text) in texts.iter().enumerate() {
        backend
            .create_document(
                "chunks",
                json!({"_key": format!("{space_id}-{index}"), "space_id": space_id, "text": text}),
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn evidence_search_finds_the_space_s_own_chunk_when_another_space_outranks_it() {
    let backend = NativeBackend::new();
    // Ten chunks of another space match every query word; this space's only
    // chunk matches one word and names neither endpoint, so only the
    // search can find it.
    let crowd = ["Acme supplies DataCloud. Acme supplies DataCloud again."; 10];
    chunks_in(&backend, "s2", &crowd).await;
    chunks_in(
        &backend,
        "s1",
        &["The vendor supplies the platform to banks."],
    )
    .await;
    let provider = Script::new(vec![hint(
        "Acme",
        "SUPPLIES",
        "DataCloud",
        &["supplies the platform"],
    )]);
    reset_folds();
    let report = propose_neurons_via_backend(&provider, &space(), &gaps()[..1], &backend, "s1")
        .await
        .unwrap();
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    let prompts = provider.prompts.lock().unwrap();
    assert!(prompts[0].contains("The vendor supplies the platform to banks."));
    assert!(
        !prompts[0].contains("again"),
        "another space's chunk reached the model"
    );
    assert_eq!(folds(), 1, "only this space's chunk is folded, once");
}

#[test]
fn chunks_are_found_by_id_and_a_repeated_id_finds_the_first() {
    let chunks = vec![chunk("a", "first"), chunk("b", "B"), chunk("a", "second")];
    let corpus = FoldedCorpus::new(&chunks);
    assert_eq!(corpus.get("a").unwrap().text, "first");
    assert_eq!(corpus.get("b").unwrap().text, "B");
    assert!(corpus.get("c").is_none());
    assert!(corpus.contains_folded("b"));
    assert!(!corpus.contains_folded("B"), "the needle is already folded");
}
