//! Every construct step that calls the completion provider marks the
//! provider's error as a provider failure, so a server can answer with its
//! fixed 502; a proposal's skip reason, which reaches the caller, names the
//! failure without the upstream text.

use std::sync::Mutex;

use cognigraph_core::CogniGraphError;
use cognigraph_embeddings::completion::CompletionProvider;
use cognigraph_embeddings::is_provider_failure;
use serde_json::{Value, json};

use crate::types::{Chunk, EvalQuestion, EvalSpec, Fact, Neuron, SpaceType};

const MARKER: &str = "UPSTREAM-SECRET-7f3a";

/// Answers with the scripted values in order, then fails as a provider
/// would, with a plain (unmarked) error.
struct FailsAfter(Mutex<Vec<Value>>);

impl FailsAfter {
    fn now() -> Self {
        Self(Mutex::new(Vec::new()))
    }
    fn after(values: Vec<Value>) -> Self {
        Self(Mutex::new(values))
    }
}

#[async_trait::async_trait]
impl CompletionProvider for FailsAfter {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        let mut values = self.0.lock().unwrap();
        if values.is_empty() {
            anyhow::bail!("completion error (401): {MARKER} key over quota");
        }
        Ok(values.remove(0))
    }
    fn model_name(&self) -> &str {
        "fails-after"
    }
}

fn chunk(id: &str, text: &str) -> Chunk {
    Chunk {
        id: id.into(),
        title: String::new(),
        text: text.into(),
    }
}

fn assert_marked(error: &anyhow::Error) {
    assert!(is_provider_failure(error), "{error:#}");
}

#[tokio::test]
async fn judging_marks_a_failed_screen_and_a_failed_judgement() {
    let neuron = Neuron {
        id: "hint-1".into(),
        source: "Nimbus".into(),
        relation: "SUPPLIES".into(),
        target: "DataCloud".into(),
        triggers: vec!["runs on nimbus".into()],
        evidence: vec!["DataCloud runs on Nimbus".into()],
        ..Neuron::default()
    };
    let chunks = vec![chunk("c1", "DataCloud runs on Nimbus infrastructure.")];
    let screen = json!({"tainted": false, "confidence": 0.98, "reasoning": "clean"});
    for provider in [FailsAfter::now(), FailsAfter::after(vec![screen])] {
        let error = crate::judge_neuron(&provider, &neuron, &chunks)
            .await
            .unwrap_err();
        assert_marked(&error);
    }
}

#[tokio::test]
async fn drafting_marks_a_failure_at_either_stage() {
    let chunks = vec![chunk("c1", "Harbor selected the Stack+ platform in 2024.")];
    let entities = json!({"entities": [
        {"name": "Harbor", "type": "org", "aliases": []},
        {"name": "Stack+", "type": "platform", "aliases": []}
    ]});
    for provider in [FailsAfter::now(), FailsAfter::after(vec![entities])] {
        let error = crate::draft_space_type(&provider, "pilot", &chunks, 10)
            .await
            .unwrap_err();
        assert_marked(&error);
    }
}

#[tokio::test]
async fn side_view_generation_marks_the_failure() {
    let error = crate::sideviews::generate_sideviews(&FailsAfter::now(), "Some passage.", 2)
        .await
        .unwrap_err();
    assert_marked(&error);
}

#[tokio::test]
async fn answering_marks_a_failed_answer_and_a_failed_critic() {
    use cognigraph_core::GraphBackend;
    let backend = cognigraph_native::NativeBackend::new();
    // The facts collection exists, with nothing in this space.
    backend
        .create_document("facts", json!({"space_id": "other"}))
        .await
        .unwrap();
    let space: SpaceType = serde_json::from_value(json!({"id": "s"})).unwrap();
    let spec = EvalSpec {
        space_id: "s".into(),
        questions: vec![EvalQuestion {
            id: "q1".into(),
            question: "Who supplies DataCloud?".into(),
            expected_facts: vec![],
            forbidden_facts: vec![],
        }],
    };
    let opts = || crate::AnswerOpts {
        two_pass: true,
        ..Default::default()
    };
    for provider in [
        FailsAfter::now(),
        FailsAfter::after(vec![json!({"facts": []})]),
    ] {
        let error = crate::answer_eval_with(&backend, "s", &space, &[], &spec, &provider, opts())
            .await
            .unwrap_err();
        assert_marked(&error);
    }
}

#[tokio::test]
async fn directed_extraction_answers_the_fixed_provider_error() {
    let taxonomy = vec![crate::directed::DirectedRelation {
        relation: "SUPPLIES".into(),
        description: "one company supplies another".into(),
        require_in_sentence: vec!["supplies".into()],
    }];
    let chunks = vec![chunk("c1", "Nimbus supplies DataCloud.")];
    let error = crate::directed_extract(&taxonomy, &chunks, &FailsAfter::now())
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            CogniGraphError::ProviderUnavailable {
                provider: "completion"
            }
        ),
        "{error:?}"
    );
    assert!(!error.to_string().contains(MARKER));
}

fn harbor_space() -> SpaceType {
    serde_json::from_value(json!({
        "id": "s",
        "entities": [
            {"name": "Harbor", "type": "org", "aliases": []},
            {"name": "Harbor Chat", "type": "product", "aliases": []}
        ],
        "relation_rules": []
    }))
    .unwrap()
}

const FIXED_REASON: &str =
    "completion error: the completion provider failed; the server log has the details";

#[tokio::test]
async fn a_failed_neuron_proposal_is_skipped_without_the_upstream_text() {
    let fact = Fact::parse("Harbor --CO_DEVELOPED--> Harbor Chat").unwrap();
    let chunks = vec![chunk(
        "c1",
        "Harbor co-developed Harbor Chat with partners.",
    )];
    let report = crate::propose::propose_neurons_report(
        &FailsAfter::now(),
        &harbor_space(),
        &[fact],
        &chunks,
    )
    .await
    .unwrap();
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].reason, FIXED_REASON);
}

#[tokio::test]
async fn a_failed_blocker_proposal_is_skipped_without_the_upstream_text() {
    let space: SpaceType = serde_json::from_value(json!({
        "id": "s",
        "entities": [
            {"name": "Harbor", "type": "org", "aliases": []},
            {"name": "Harbor Chat", "type": "product", "aliases": []}
        ],
        "relation_rules": [
            {"source": "Harbor", "relation": "CO_DEVELOPED", "target": "Harbor Chat",
             "when_any": ["co-developed harbor chat"]}
        ]
    }))
    .unwrap();
    let fact = Fact::parse("Harbor --CO_DEVELOPED--> Harbor Chat").unwrap();
    let chunks = vec![chunk(
        "c1",
        "Rumors allege Harbor co-developed Harbor Chat.",
    )];
    let report =
        crate::propose::propose_blockers_report(&FailsAfter::now(), &space, &[fact], &chunks)
            .await
            .unwrap();
    assert_eq!(report.skipped.len(), 1, "{:?}", report.skipped);
    assert_eq!(report.skipped[0].reason, FIXED_REASON);
}
