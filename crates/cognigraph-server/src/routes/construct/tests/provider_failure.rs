//! A failing completion provider reaches the caller of a construct route as
//! the fixed provider error, never with the upstream text; a proposal the
//! provider could not answer is skipped with the fixed reason.

use super::*;

const MARKER: &str = "UPSTREAM-SECRET-7f3a";

/// Fails every call as a provider would, with the upstream text in the error.
struct FailingCompletion;

#[async_trait::async_trait]
impl cognigraph_embeddings::completion::CompletionProvider for FailingCompletion {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        Err(cognigraph_embeddings::ProviderError::wrap(anyhow::anyhow!(
            "completion error (401): {MARKER} key over quota"
        )))
    }
    fn model_name(&self) -> &str {
        "scripted"
    }
}

fn assert_fixed<T: std::fmt::Debug>(result: Result<T, AppError>) {
    match result {
        Err(AppError(
            ref error @ CogniGraphError::ProviderUnavailable {
                provider: "completion",
            },
        )) => assert!(!error.to_string().contains(MARKER)),
        other => panic!("expected the fixed provider error, got {other:?}"),
    }
}

async fn ingested(state: AppState) -> AppState {
    let _ = ingest(
        State(state.clone()),
        Json(IngestRequest {
            space_type: "acme".into(),
            chunks: chunks("Nimbus hosts the DataCloud platform for Acme."),
        }),
    )
    .await
    .unwrap();
    state
}

#[tokio::test]
async fn drafting_answers_the_fixed_provider_error() {
    let state = seeded_state().await.with_completion(FailingCompletion);
    let result = draft_sync(
        state,
        None,
        DraftRequest {
            space_type: "pilot".into(),
            chunks: chunks("Vellum built the Kite platform."),
            sample_cap: None,
            per_document: false,
            run_async: false,
        },
    )
    .await;
    assert_fixed(result);
}

#[tokio::test]
async fn answer_evaluation_answers_the_fixed_provider_error() {
    let state = ingested(seeded_state().await.with_completion(FailingCompletion)).await;
    let result = answer_eval_route(
        State(state),
        Json(AnswerEvalRequest {
            space_type: "acme".into(),
            eval: Some(EvalSpec {
                space_id: "acme".into(),
                questions: vec![cognigraph_construct::EvalQuestion {
                    id: "q1".into(),
                    question: "Who hosts DataCloud?".into(),
                    expected_facts: vec![],
                    forbidden_facts: vec![],
                }],
            }),
            two_pass: false,
            evidence_sentences: false,
        }),
    )
    .await;
    assert_fixed(result);
}

#[tokio::test]
async fn review_answers_the_fixed_provider_error() {
    let state = ingested(seeded_state().await.with_judge(FailingCompletion)).await;
    store_policy(&state, json!({})).await;
    store_proposed(&state, "h-failing-judge", "HOSTS").await;
    let result = review(
        State(state),
        Json(ReviewRequest {
            space_type: "acme".into(),
            limit: None,
            rejudge: false,
        }),
    )
    .await;
    assert_fixed(result);
}

#[tokio::test]
async fn a_proposal_the_provider_could_not_answer_is_skipped_with_the_fixed_reason() {
    let state = ingested(seeded_state().await.with_completion(FailingCompletion)).await;
    let Json(response) = propose(
        State(state),
        None,
        Json(ProposeRequest {
            space_type: "acme".into(),
            gaps: Some(vec!["Nimbus --HOSTS--> DataCloud".into()]),
            eval: None,
            side_views: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(response["stored"], 0);
    assert_eq!(
        response["skipped"][0]["reason"],
        "completion error: the completion provider failed; the server log has the details"
    );
    assert!(!response.to_string().contains(MARKER));
}
