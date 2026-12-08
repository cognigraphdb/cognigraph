//! Model output is untrusted. A proposal keeps only what its path asked
//! for: the kind is forced, fields of other kinds and the review stamp are
//! cleared, and evidence quotes that do not occur verbatim are dropped (all
//! of them dropped is a refused attempt). A drafting or answering response
//! without its expected array is an error, never an empty contribution.

use std::sync::Mutex;

use cognigraph_core::GraphBackend;
use cognigraph_embeddings::completion::CompletionProvider;
use serde_json::{Value, json};

use crate::types::{Chunk, EvalQuestion, EvalSpec, Fact, NeuronKind, SpaceType};

/// Returns scripted responses in order, one per call.
struct Scripted(Mutex<Vec<Value>>);

impl Scripted {
    fn new(values: Vec<Value>) -> Self {
        Self(Mutex::new(values))
    }
}

#[async_trait::async_trait]
impl CompletionProvider for Scripted {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        let mut values = self.0.lock().unwrap();
        anyhow::ensure!(!values.is_empty(), "no scripted response left");
        Ok(values.remove(0))
    }
    fn model_name(&self) -> &str {
        "scripted"
    }
}

fn space() -> SpaceType {
    serde_json::from_value(json!({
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
    .unwrap()
}

fn chunk(id: &str, text: &str) -> Chunk {
    Chunk {
        id: id.into(),
        title: String::new(),
        text: text.into(),
    }
}

fn fact() -> Fact {
    Fact::parse("Harbor --CO_DEVELOPED--> Harbor Chat").unwrap()
}

/// A completion that answers with another kind and governance fields.
fn smuggling(kind: &str, trigger: &str, evidence: Value) -> Value {
    json!({
        "id": "harbor-made-chat", "type": kind, "confidence": 0.9,
        "rationale": "test", "source": "Harbor", "relation": "CO_DEVELOPED",
        "target": "Harbor Chat", "when_any": [trigger],
        "evidence": evidence,
        "entity": "Harbor", "aliases": ["Harbour"], "boost": 5.0,
        "reviewed_by": "admin"
    })
}

#[tokio::test]
async fn a_hint_proposal_is_a_hint_whatever_the_model_says() {
    let chunks = [chunk(
        "c1",
        "Harbor co-developed Harbor Chat with its partners.",
    )];
    for kind in ["alias", "relation_blocker", "relation_rank_hint"] {
        let provider = Scripted::new(vec![smuggling(
            kind,
            "co-developed Harbor Chat",
            json!(["Harbor co-developed Harbor Chat", "an invented quote"]),
        )]);
        let report =
            crate::propose::propose_neurons_report(&provider, &space(), &[fact()], &chunks)
                .await
                .unwrap();
        assert!(report.skipped.is_empty(), "{kind}: {:?}", report.skipped);
        let neuron = &report.set.neurons[0];
        assert_eq!(neuron.kind, NeuronKind::RelationHint, "{kind}");
        assert_eq!(neuron.reviewed_by, None, "{kind}");
        assert!(
            neuron.entity.is_empty() && neuron.aliases.is_empty(),
            "{kind}"
        );
        assert_eq!(neuron.boost, 0.0, "{kind}");
        assert_eq!(
            neuron.evidence,
            vec!["Harbor co-developed Harbor Chat"],
            "{kind}"
        );
    }
}

#[tokio::test]
async fn a_hint_proposal_without_verbatim_evidence_is_refused() {
    let chunks = [chunk(
        "c1",
        "Harbor co-developed Harbor Chat with its partners.",
    )];
    let invented = smuggling(
        "relation_hint",
        "co-developed Harbor Chat",
        json!(["Harbor built a chat product"]),
    );
    let provider = Scripted::new(vec![invented.clone(), invented]);
    let report = crate::propose::propose_neurons_report(&provider, &space(), &[fact()], &chunks)
        .await
        .unwrap();
    assert!(report.set.neurons.is_empty());
    assert!(
        report.skipped[0]
            .reason
            .contains("evidence quotes were paraphrased"),
        "{:?}",
        report.skipped
    );
}

#[tokio::test]
async fn a_blocker_proposal_is_a_blocker_and_quotes_the_violating_chunk() {
    let chunks = [chunk(
        "v1",
        "Rumors allege a rival co-developed Harbor Chat with partners.",
    )];
    let provider = Scripted::new(vec![smuggling(
        "alias",
        "rumors allege",
        json!(["Rumors allege a rival", "an invented quote"]),
    )]);
    let report = crate::propose::propose_blockers_report(&provider, &space(), &[fact()], &chunks)
        .await
        .unwrap();
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    let neuron = &report.set.neurons[0];
    assert_eq!(neuron.kind, NeuronKind::RelationBlocker);
    assert_eq!(neuron.reviewed_by, None);
    assert!(neuron.entity.is_empty() && neuron.aliases.is_empty());
    assert_eq!(neuron.boost, 0.0);
    assert_eq!(neuron.evidence, vec!["Rumors allege a rival"]);
}

#[tokio::test]
async fn a_drafting_response_without_its_array_is_an_error() {
    let chunks = [chunk(
        "c1",
        "Harbor co-developed Harbor Chat with its partners.",
    )];
    let entities = json!({"entities": [{"name": "Harbor", "type": "org", "aliases": []}]});
    for responses in [
        vec![json!({})],
        vec![json!({"entities": "Harbor"})],
        vec![json!({"entities": [42]})],
        vec![entities.clone(), json!({})],
        vec![entities.clone(), json!({"rules": {"source": "Harbor"}})],
    ] {
        let shown = format!("{responses:?}");
        let provider = Scripted::new(responses);
        let error = crate::draft::draft_space_type(&provider, "s", &chunks, 8)
            .await
            .map(|_| ())
            .expect_err(&shown);
        assert!(error.to_string().contains("draft"), "{shown}: {error}");
    }
    // An empty array is an answer, not a malformed envelope.
    let provider = Scripted::new(vec![json!({"entities": []}), json!({"rules": []})]);
    crate::draft::draft_space_type(&provider, "s", &chunks, 8)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_answer_without_its_facts_array_is_an_error() {
    let backend = cognigraph_native::NativeBackend::new();
    backend
        .create_document("facts", json!({"space_id": "other"}))
        .await
        .unwrap();
    let space: SpaceType = serde_json::from_value(json!({"id": "s"})).unwrap();
    let spec = EvalSpec {
        space_id: "s".into(),
        questions: vec![EvalQuestion {
            id: "q1".into(),
            question: "Who co-developed Harbor Chat?".into(),
            expected_facts: vec![],
            forbidden_facts: vec!["Harbor --CO_DEVELOPED--> Harbor Chat".into()],
        }],
    };
    let opts = |two_pass| crate::AnswerOpts {
        two_pass,
        ..Default::default()
    };
    for (two_pass, responses) in [
        (false, vec![json!({})]),
        (false, vec![json!({"facts": "none"})]),
        (false, vec![json!({"facts": [1]})]),
        (true, vec![json!({"facts": []}), json!({})]),
        (
            true,
            vec![json!({"facts": []}), json!({"facts": [{"x": 1}]})],
        ),
    ] {
        let shown = format!("{responses:?}");
        let provider = Scripted::new(responses);
        let error =
            crate::answer_eval_with(&backend, "s", &space, &[], &spec, &provider, opts(two_pass))
                .await
                .map(|_| ())
                .expect_err(&shown);
        assert!(error.to_string().contains("facts"), "{shown}: {error}");
    }
    let provider = Scripted::new(vec![json!({"facts": []})]);
    let outcome =
        crate::answer_eval_with(&backend, "s", &space, &[], &spec, &provider, opts(false))
            .await
            .unwrap();
    assert_eq!(outcome.questions[0].forbidden_asserted, 0);
}

#[tokio::test]
async fn an_evidence_quote_may_carry_surrounding_punctuation() {
    let chunks = [chunk(
        "c1",
        "Harbor co-developed Harbor Chat with its partners.",
    )];
    let provider = Scripted::new(vec![smuggling(
        "relation_hint",
        "co-developed Harbor Chat",
        json!([
            "\"Harbor co-developed Harbor Chat.\"",
            "Harbor co-developed Harbor Chat, "
        ]),
    )]);
    let report = crate::propose::propose_neurons_report(&provider, &space(), &[fact()], &chunks)
        .await
        .unwrap();
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert_eq!(report.set.neurons[0].evidence.len(), 2);
}
