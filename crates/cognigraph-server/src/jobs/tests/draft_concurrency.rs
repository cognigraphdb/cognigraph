//! Concurrent writers of one draft: a first pass never replaces an
//! accumulator another active job writes, and a pass writes nothing when the
//! stored draft changed while it ran.

use super::draft_resume::{
    SPACE, document_answers, error_text, stored_draft_of, synchronous_draft,
};
use super::*;

pub(super) async fn accumulator_of(raw: &NativeBackend, writer: &str) -> Value {
    let mut doc = synchronous_draft();
    doc["status"] = json!("drafting");
    doc["drafting_job"] = json!(writer);
    raw.ensure_collection(SPACE_TYPE_DRAFTS, CollectionType::Document)
        .await
        .unwrap();
    raw.create_document(SPACE_TYPE_DRAFTS, doc).await.unwrap();
    raw.get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_first_pass_does_not_replace_an_accumulator_another_running_job_writes() {
    let raw = Arc::new(NativeBackend::new());
    seed_raw(&*raw).await;
    let state =
        AppState::new_shared(raw.clone()).with_completion(SeqCompletion(Mutex::new(Vec::new())));
    state.jobs.pause_worker_claims();
    let running = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "draft-running",
            JobKind::ConstructDraft,
            json!({ "space_type": SPACE, "chunks": [{ "id": "a1", "text": "MAXALT is a drug." }] }),
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    let stored = accumulator_of(&raw, &running).await;
    let scoped = TenantScoped::new("default".into(), raw.clone() as Arc<dyn GraphBackend>);

    let refused = state
        .jobs
        .claim_draft_accumulator("default", &scoped, SPACE, "job-mine", 0)
        .await;
    assert!(
        matches!(refused, Err(CogniGraphError::DocumentConflict(ref message)) if message.contains(&running)),
        "{refused:?}"
    );
    // The writer itself continues; a resumed pass of another job never does.
    let own = state
        .jobs
        .claim_draft_accumulator("default", &scoped, SPACE, &running, 1)
        .await
        .unwrap();
    assert_eq!(own, Some(stored));

    // A finished draft (status `draft`) is not held, even while its job is
    // still being marked succeeded.
    let mut finished = stored_draft_of(&raw).await;
    finished["status"] = json!("draft");
    raw.replace_document(SPACE_TYPE_DRAFTS, SPACE, finished)
        .await
        .unwrap();
    state
        .jobs
        .claim_draft_accumulator("default", &scoped, SPACE, "job-mine", 0)
        .await
        .unwrap();

    // A writer with no record (or a finished one) no longer holds it.
    raw.delete_document(SPACE_TYPE_DRAFTS, SPACE).await.unwrap();
    let stale = accumulator_of(&raw, "job-gone").await;
    let replaced = state
        .jobs
        .claim_draft_accumulator("default", &scoped, SPACE, "job-mine", 0)
        .await
        .unwrap();
    assert_eq!(replaced, Some(stale));
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_pass_writes_nothing_when_the_draft_changed_while_it_ran() {
    let raw = Arc::new(NativeBackend::new());
    seed_raw(&*raw).await;
    let state =
        AppState::new_shared(raw.clone()).with_completion(SeqCompletion(Mutex::new(Vec::new())));
    let scoped = TenantScoped::new("default".into(), raw.clone() as Arc<dyn GraphBackend>);
    let changed = |result: Result<(), CogniGraphError>| {
        matches!(result, Err(CogniGraphError::DocumentConflict(_)))
    };

    // Nothing was stored when the pass started, a draft is now.
    let stored = accumulator_of(&raw, "job-mine").await;
    assert!(changed(
        state
            .jobs
            .ensure_draft_unchanged(&scoped, SPACE, &None)
            .await
    ));
    // The draft the pass started from is still there.
    let claimed = Some(stored.clone());
    state
        .jobs
        .ensure_draft_unchanged(&scoped, SPACE, &claimed)
        .await
        .unwrap();
    // It was replaced.
    raw.delete_document(SPACE_TYPE_DRAFTS, SPACE).await.unwrap();
    accumulator_of(&raw, "job-other").await;
    assert!(changed(
        state
            .jobs
            .ensure_draft_unchanged(&scoped, SPACE, &claimed)
            .await
    ));
    // It was deleted.
    raw.delete_document(SPACE_TYPE_DRAFTS, SPACE).await.unwrap();
    assert!(changed(
        state
            .jobs
            .ensure_draft_unchanged(&scoped, SPACE, &claimed)
            .await
    ));
    // The space was accepted while the draft stayed as it was.
    raw.create_document(SPACE_TYPE_DRAFTS, stored.clone())
        .await
        .unwrap();
    let restored = raw.get_document(SPACE_TYPE_DRAFTS, SPACE).await.unwrap();
    state
        .jobs
        .ensure_draft_unchanged(&scoped, SPACE, &restored)
        .await
        .unwrap();
    raw.create_document(SPACE_TYPES, synchronous_draft())
        .await
        .unwrap();
    assert!(changed(
        state
            .jobs
            .ensure_draft_unchanged(&scoped, SPACE, &restored)
            .await
    ));
    state.jobs.shutdown().await;
}

/// Answers like `SeqCompletion`, and on its first call writes a complete
/// draft of the space, as a synchronous draft landing mid-pass would.
struct LandsADraft(Arc<NativeBackend>, SeqCompletion);

#[async_trait::async_trait]
impl CompletionProvider for LandsADraft {
    async fn complete_json(
        &self,
        system: &str,
        user: &str,
        schema: &Value,
    ) -> anyhow::Result<Value> {
        if self
            .0
            .get_document(SPACE_TYPE_DRAFTS, SPACE)
            .await?
            .is_none()
        {
            self.0
                .ensure_collection(SPACE_TYPE_DRAFTS, CollectionType::Document)
                .await?;
            self.0
                .create_document(SPACE_TYPE_DRAFTS, synchronous_draft())
                .await?;
        }
        self.1.complete_json(system, user, schema).await
    }
    fn model_name(&self) -> &str {
        "scripted"
    }
}

#[tokio::test]
async fn a_pass_writes_nothing_when_a_draft_lands_while_its_completions_run() {
    let raw = Arc::new(NativeBackend::new());
    seed_raw(&*raw).await;
    let state = AppState::new_shared(raw.clone()).with_completion(LandsADraft(
        raw.clone(),
        SeqCompletion(Mutex::new(document_answers())),
    ));
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "draft-landed",
            JobKind::ConstructDraft,
            json!({ "space_type": SPACE, "chunks": [{ "id": "a1", "title": "Label A", "text": "MAXALT is a migraine treatment." }] }),
        )
        .await
        .unwrap();
    let job = wait_terminal(&state, &submission.job.id).await;
    assert_eq!(job.status, JobStatus::Failed);
    assert!(
        error_text(&job).contains("changed while this pass ran"),
        "{}",
        error_text(&job)
    );
    let stored = raw
        .get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored["description"],
        json!("drafted synchronously"),
        "the landed draft stays"
    );
    state.jobs.shutdown().await;
}
