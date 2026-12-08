//! A synchronous draft does not replace the accumulator a draft job that is
//! still queued or running writes; an accumulator whose job is gone or
//! finished is replaced as any earlier unaccepted draft is.

use super::*;
use cognigraph_embeddings::completion::CompletionProvider;
use std::sync::Arc;

fn request(run_async: bool) -> DraftRequest {
    DraftRequest {
        space_type: "pilot".into(),
        chunks: chunks("Vellum built the Kite platform."),
        sample_cap: None,
        per_document: false,
        run_async,
    }
}

async fn accumulator(state: &AppState, writer: &str) -> Value {
    state
        .managed_backend
        .ensure_collection(
            "space_type_drafts",
            cognigraph_core::CollectionType::Document,
        )
        .await
        .unwrap();
    state
        .managed_backend
        .create_document(
            "space_type_drafts",
            json!({
                "_key": "pilot", "id": "pilot", "name": "pilot", "version": 1,
                "description": "", "entities": [], "relation_rules": [],
                "status": "drafting", "drafting_job": writer,
                "documents_drafted": 1, "documents_total": 2,
            }),
        )
        .await
        .unwrap();
    stored(state).await
}

async fn stored(state: &AppState) -> Value {
    state
        .managed_backend
        .get_document("space_type_drafts", "pilot")
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_synchronous_draft_refuses_an_accumulator_a_queued_job_writes() {
    let state = seeded_state()
        .await
        .with_completion(ScriptedCompletion(json!({ "entities": [], "rules": [] })));
    state.jobs.pause_worker_claims();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("Idempotency-Key", "draft-pilot-queued".parse().unwrap());
    let accepted = draft(State(state.clone()), None, headers, Json(request(true)))
        .await
        .unwrap();
    let job = accepted
        .headers()
        .get(axum::http::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .trim_start_matches("/api/jobs/")
        .to_string();
    let before = accumulator(&state, &job).await;

    let refused = draft(
        State(state.clone()),
        None,
        axum::http::HeaderMap::new(),
        Json(request(false)),
    )
    .await;
    assert!(
        matches!(
            refused,
            Err(AppError(CogniGraphError::DocumentConflict(ref message))) if message.contains(&job)
        ),
        "the synchronous draft names the job writing the accumulator"
    );
    assert_eq!(stored(&state).await, before, "the accumulator is untouched");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_synchronous_draft_replaces_an_accumulator_whose_job_is_gone() {
    let state = seeded_state()
        .await
        .with_completion(ScriptedCompletion(json!({ "entities": [], "rules": [] })));
    accumulator(&state, "job-gone").await;

    draft(
        State(state.clone()),
        None,
        axum::http::HeaderMap::new(),
        Json(request(false)),
    )
    .await
    .unwrap();
    let replaced = stored(&state).await;
    assert_eq!(replaced["status"], json!("draft"));
    assert!(replaced.get("drafting_job").is_none());
    state.jobs.shutdown().await;
}

/// The store an accumulator lands in, and the job it is stamped with.
type Landing = (Arc<dyn GraphBackend>, Arc<std::sync::Mutex<String>>);

/// Answers every call with an empty draft and counts the calls; when given a
/// writer, makes the stored draft that writer's accumulator on its first
/// call, as a draft job starting during the request would.
struct Observed {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    lands: Option<Landing>,
}

#[async_trait::async_trait]
impl CompletionProvider for Observed {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        let first = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        if first && let Some((backend, writer)) = &self.lands {
            let writer = writer.lock().unwrap().clone();
            backend
                .ensure_collection(
                    "space_type_drafts",
                    cognigraph_core::CollectionType::Document,
                )
                .await?;
            backend
                .create_document(
                    "space_type_drafts",
                    json!({
                        "_key": "pilot", "id": "pilot", "name": "pilot", "version": 1,
                        "description": "", "entities": [], "relation_rules": [],
                        "status": "drafting", "drafting_job": writer,
                    }),
                )
                .await?;
        }
        Ok(json!({ "entities": [], "rules": [] }))
    }
    fn model_name(&self) -> &str {
        "observed"
    }
}

/// A queued draft job of `pilot` (worker claims paused), by id.
async fn queued_job(state: &AppState) -> String {
    state.jobs.pause_worker_claims();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("Idempotency-Key", "draft-pilot-observed".parse().unwrap());
    draft(State(state.clone()), None, headers, Json(request(true)))
        .await
        .unwrap()
        .headers()
        .get(axum::http::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .trim_start_matches("/api/jobs/")
        .to_string()
}

#[tokio::test]
async fn a_refused_synchronous_draft_spends_no_completion() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let state = seeded_state().await.with_completion(Observed {
        calls: calls.clone(),
        lands: None,
    });
    let job = queued_job(&state).await;
    accumulator(&state, &job).await;
    let refused = draft(
        State(state.clone()),
        None,
        axum::http::HeaderMap::new(),
        Json(request(false)),
    )
    .await;
    assert!(refused.is_err());
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_synchronous_draft_does_not_replace_an_accumulator_that_appeared_during_its_call() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let writer = Arc::new(std::sync::Mutex::new(String::new()));
    let base = seeded_state().await;
    let state = base.clone().with_completion(Observed {
        calls: calls.clone(),
        lands: Some((base.managed_backend.clone(), writer.clone())),
    });
    let job = queued_job(&state).await;
    *writer.lock().unwrap() = job.clone();

    let refused = draft(
        State(state.clone()),
        None,
        axum::http::HeaderMap::new(),
        Json(request(false)),
    )
    .await;
    assert!(
        calls.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "the model was called"
    );
    assert!(
        matches!(
            refused,
            Err(AppError(CogniGraphError::DocumentConflict(ref message))) if message.contains(&job)
        ),
        "the accumulator that appeared during the call is not replaced"
    );
    assert_eq!(stored(&state).await["drafting_job"], json!(job));
    state.jobs.shutdown().await;
}
