//! A job that fails because a provider failed records the fixed provider
//! message, never the upstream text: the job record is readable by clients.

use super::*;

const MARKER: &str = "UPSTREAM-SECRET-7f3a";

/// Fails every completion call as a provider would.
struct FailingCompletion;

#[async_trait::async_trait]
impl CompletionProvider for FailingCompletion {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        Err(cognigraph_embeddings::ProviderError::wrap(anyhow::anyhow!(
            "completion error (401): {MARKER} key over quota"
        )))
    }
    fn model_name(&self) -> &str {
        "scripted"
    }
}

/// Answers every completion call with one question/answer pair.
struct OnePair;

#[async_trait::async_trait]
impl CompletionProvider for OnePair {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        Ok(json!({"pairs": [{"question": "Who supplies Compound X?", "answer": "Meridian"}]}))
    }
    fn model_name(&self) -> &str {
        "scripted"
    }
}

/// Fails every embedding call as a provider would.
struct FailingEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FailingEmbedder {
    async fn embed(&self, _: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Err(cognigraph_embeddings::ProviderError::wrap(anyhow::anyhow!(
            "embedding error (500): <html>{MARKER} internal-gw.example.test</html>"
        )))
    }
}

/// Answers with no vectors at all, whatever it is asked.
struct NoVectors;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for NoVectors {
    async fn embed(&self, _: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(Vec::new())
    }
}

async fn failed_message(state: &AppState, id: &str) -> String {
    let job = wait_terminal(state, id).await;
    assert_eq!(job.status, JobStatus::Failed, "job: {:?}", job.error);
    let error = job.header.error.expect("a failed job records its error");
    assert!(!error.to_string().contains(MARKER), "{error}");
    error["message"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_draft_job_records_the_fixed_provider_message() {
    let state = seeded().await.with_completion(FailingCompletion);
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "draft-failing",
            JobKind::ConstructDraft,
            json!({
                "space_type": "labels",
                "chunks": [{ "id": "a1", "title": "Label A", "text": "MAXALT treats migraine." }],
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        failed_message(&state, &submission.job.id).await,
        "The completion provider failed; the server log has the details"
    );
    state.jobs.shutdown().await;
}

async fn sideviews_job(
    completion: impl CompletionProvider + 'static,
    embedder: impl cognigraph_embeddings::EmbeddingProvider + 'static,
) -> (AppState, String) {
    let state = seeded()
        .await
        .with_sideviews_completion(Arc::new(completion))
        .with_embedder(embedder);
    state
        .managed_backend
        .create_document(
            "notes",
            json!({"_key": "n1", "text": "Meridian supplies Compound X."}),
        )
        .await
        .unwrap();
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "sideviews-failing",
            JobKind::SideviewsGenerate,
            json!({ "collection": "notes", "count": 1 }),
        )
        .await
        .unwrap();
    (state, submission.job.header.id)
}

#[tokio::test]
async fn a_side_view_job_records_the_fixed_message_when_generation_fails() {
    let (state, id) = sideviews_job(FailingCompletion, NoVectors).await;
    assert_eq!(
        failed_message(&state, &id).await,
        "The completion provider failed; the server log has the details"
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_side_view_job_records_the_fixed_message_when_embedding_fails() {
    for embedder in [
        Box::new(FailingEmbedder) as Box<dyn cognigraph_embeddings::EmbeddingProvider>,
        Box::new(NoVectors),
    ] {
        let (state, id) = sideviews_job(OnePair, BoxedEmbedder(embedder)).await;
        assert_eq!(
            failed_message(&state, &id).await,
            "The embedding provider failed; the server log has the details"
        );
        state.jobs.shutdown().await;
    }
}

struct BoxedEmbedder(Box<dyn cognigraph_embeddings::EmbeddingProvider>);

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for BoxedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        self.0.embed(texts).await
    }
}
