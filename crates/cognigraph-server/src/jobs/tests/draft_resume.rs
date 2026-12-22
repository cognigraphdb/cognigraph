//! A resumed draft job continues only its own accumulator. When the stored
//! draft was deleted, replaced by a synchronous draft or another job, or the
//! space was accepted meanwhile, the resumed pass fails closed and writes
//! nothing.

use super::draft_concurrency::accumulator_of;
use super::*;

pub(super) const SPACE: &str = "labels";

/// A scripted provider a test can queue more answers on after handing it over.
struct Shared(Arc<SeqCompletion>);

#[async_trait::async_trait]
impl CompletionProvider for Shared {
    async fn complete_json(
        &self,
        system: &str,
        user: &str,
        schema: &Value,
    ) -> anyhow::Result<Value> {
        self.0.complete_json(system, user, schema).await
    }
    fn model_name(&self) -> &str {
        self.0.model_name()
    }
}

pub(super) fn document_answers() -> Vec<Value> {
    vec![
        json!({ "entities": [
            { "name": "MAXALT", "type": "drug", "aliases": [] },
            { "name": "migraine", "type": "condition", "aliases": [] }
        ]}),
        json!({ "rules": [
            { "source": "MAXALT", "relation": "TREATS", "target": "migraine",
              "when_any": ["maxalt is a migraine treatment"] }
        ]}),
    ]
}

/// A draft job that drafted document 0, then failed on document 1 because
/// the scripted provider ran out of answers.
async fn failed_after_first_pass(key: &str) -> (Arc<NativeBackend>, AppState, String) {
    failed_with_answers(key).await.0
}

pub(super) async fn failed_with_answers(
    key: &str,
) -> ((Arc<NativeBackend>, AppState, String), Arc<SeqCompletion>) {
    let raw = Arc::new(NativeBackend::new());
    seed_raw(&*raw).await;
    let answers = Arc::new(SeqCompletion(Mutex::new(document_answers())));
    let state = AppState::new_shared(raw.clone()).with_completion(Shared(answers.clone()));
    state.jobs.set_batch_size(1);
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            key,
            JobKind::ConstructDraft,
            json!({
                "space_type": SPACE,
                "chunks": [
                    { "id": "a1", "title": "Label A", "text": "MAXALT is a migraine treatment." },
                    { "id": "b1", "title": "Label B", "text": "Atropine is an anticholinergic." },
                ],
            }),
        )
        .await
        .unwrap();
    let job = wait_terminal(&state, &submission.job.id).await;
    assert_eq!(job.status, JobStatus::Failed, "document 1 has no answer");
    assert_eq!(job.progress.completed, 1, "document 0 was checkpointed");
    let stored = raw
        .get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored["drafting_job"], json!(submission.job.id));
    ((raw, state, submission.job.header.id), answers)
}

pub(super) async fn resume(state: &AppState, id: &str) -> JobRecord {
    state
        .jobs
        .retry(
            state.clone(),
            "default",
            "default",
            id,
            JobActor::request(None),
            "resume-after-replacement",
            RetryMode::Resume,
            None,
        )
        .await
        .unwrap();
    wait_terminal(state, id).await
}

pub(super) fn error_text(job: &JobRecord) -> String {
    job.error.as_ref().map(Value::to_string).unwrap_or_default()
}

/// A complete draft as the synchronous route writes it: no `drafting_job`.
pub(super) fn synchronous_draft() -> Value {
    json!({
        "_key": SPACE,
        "id": SPACE,
        "name": SPACE,
        "version": 1,
        "description": "drafted synchronously",
        "entities": [{ "name": "Atropine", "entity_type": "drug", "aliases": [] }],
        "relation_rules": [],
        "status": "draft",
        "drafted_by": "draft:sync@draft-policy-v1",
    })
}

#[tokio::test]
async fn a_resumed_pass_fails_closed_when_the_accumulator_was_deleted() {
    let (raw, state, id) = failed_after_first_pass("resume-deleted").await;
    raw.delete_document(SPACE_TYPE_DRAFTS, SPACE).await.unwrap();

    let job = resume(&state, &id).await;
    assert_eq!(job.status, JobStatus::Failed);
    assert!(
        error_text(&job).contains("accumulator"),
        "{}",
        error_text(&job)
    );
    assert!(
        raw.get_document(SPACE_TYPE_DRAFTS, SPACE)
            .await
            .unwrap()
            .is_none(),
        "nothing was written"
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_resumed_pass_fails_closed_when_a_synchronous_draft_replaced_the_accumulator() {
    let (raw, state, id) = failed_after_first_pass("resume-sync").await;
    raw.delete_document(SPACE_TYPE_DRAFTS, SPACE).await.unwrap();
    raw.create_document(SPACE_TYPE_DRAFTS, synchronous_draft())
        .await
        .unwrap();
    let before = raw
        .get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap();

    let job = resume(&state, &id).await;
    assert_eq!(job.status, JobStatus::Failed);
    assert!(
        error_text(&job).contains("accumulator"),
        "{}",
        error_text(&job)
    );
    let after = raw
        .get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after, before, "the newer draft is untouched");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_resumed_pass_fails_closed_when_another_job_owns_the_accumulator() {
    let (raw, state, id) = failed_after_first_pass("resume-foreign").await;
    let mut foreign = synchronous_draft();
    foreign["status"] = json!("drafting");
    foreign["drafting_job"] = json!("job-another");
    raw.delete_document(SPACE_TYPE_DRAFTS, SPACE).await.unwrap();
    raw.create_document(SPACE_TYPE_DRAFTS, foreign)
        .await
        .unwrap();
    let before = raw
        .get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap();

    let job = resume(&state, &id).await;
    assert_eq!(job.status, JobStatus::Failed);
    assert!(
        error_text(&job).contains("job-another"),
        "{}",
        error_text(&job)
    );
    let after = raw
        .get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after, before, "the other job's accumulator is untouched");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_draft_pass_fails_closed_once_the_space_was_accepted() {
    let (raw, state, id) = failed_after_first_pass("resume-accepted").await;
    // The checkpointed draft is accepted while the job is failed.
    let mut accepted = synchronous_draft();
    accepted["accepted_by"] = json!("reviewer");
    raw.create_document(SPACE_TYPES, accepted).await.unwrap();
    raw.update_document(
        SPACE_TYPE_DRAFTS,
        SPACE,
        json!({ "status": "accepted", "accepted_by": "reviewer" }),
    )
    .await
    .unwrap();
    let draft_before = raw
        .get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap();

    let job = resume(&state, &id).await;
    assert_eq!(job.status, JobStatus::Failed);
    assert!(
        error_text(&job).contains("already exists"),
        "{}",
        error_text(&job)
    );
    let draft_after = raw
        .get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(draft_after, draft_before, "the acceptance record stays");
    state.jobs.shutdown().await;
}

/// An accumulator stamped as written by `writer`.
#[tokio::test]
async fn a_restarted_job_replaces_its_own_accumulator() {
    let ((raw, state, id), answers) = failed_with_answers("restart-own").await;
    let mut queue = document_answers();
    queue.extend([
        json!({ "entities": [{ "name": "Atropine", "type": "drug", "aliases": [] }] }),
        json!({ "rules": [] }),
    ]);
    *answers.0.lock().unwrap() = queue;
    state
        .jobs
        .retry(
            state.clone(),
            "default",
            "default",
            &id,
            JobActor::request(None),
            "restart-own",
            RetryMode::Restart,
            None,
        )
        .await
        .unwrap();
    let job = wait_terminal(&state, &id).await;
    assert_eq!(job.status, JobStatus::Succeeded, "{}", error_text(&job));
    let stored = raw
        .get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored["status"], json!("draft"));
    assert_eq!(stored["documents_drafted"], json!(2));
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_failed_jobs_accumulator_may_be_replaced_by_a_first_pass() {
    let (raw, state, id) = failed_after_first_pass("replace-failed").await;
    let scoped = TenantScoped::new("default".into(), raw.clone() as Arc<dyn GraphBackend>);
    let stored = raw.get_document(SPACE_TYPE_DRAFTS, SPACE).await.unwrap();
    assert_eq!(stored.as_ref().unwrap()["drafting_job"], json!(id));
    let claimed = state
        .jobs
        .claim_draft_accumulator("default", &scoped, SPACE, "job-new", 0)
        .await
        .unwrap();
    assert_eq!(claimed, stored);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_pass_fails_closed_when_the_stored_draft_is_accepted() {
    let raw = Arc::new(NativeBackend::new());
    seed_raw(&*raw).await;
    let state =
        AppState::new_shared(raw.clone()).with_completion(SeqCompletion(Mutex::new(Vec::new())));
    let scoped = TenantScoped::new("default".into(), raw.clone() as Arc<dyn GraphBackend>);
    let mut accepted = accumulator_of(&raw, "job-mine").await;
    accepted["status"] = json!("accepted");
    raw.replace_document(SPACE_TYPE_DRAFTS, SPACE, accepted)
        .await
        .unwrap();
    for start in [0, 1] {
        let refused = state
            .jobs
            .claim_draft_accumulator("default", &scoped, SPACE, "job-mine", start)
            .await;
        assert!(
            matches!(refused, Err(CogniGraphError::DocumentConflict(ref message)) if message.contains("accepted")),
            "{refused:?}"
        );
    }
    state.jobs.shutdown().await;
}

pub(super) async fn stored_draft_of(raw: &NativeBackend) -> Value {
    raw.get_document(SPACE_TYPE_DRAFTS, SPACE)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_draft_resume_checks_the_stored_pass_before_spending_or_reporting_success() {
    for (cursor, change) in [
        (1, json!({"documents_drafted":2,"status":"draft"})),
        (1, json!({"documents_drafted":0})),
        (1, json!({"documents_total":3})),
        (1, json!({"documents_drafted":null})),
        (1, json!({"status":"draft"})),
        (1, json!({"id":"other"})),
        (2, json!({})),
        (2, json!({"documents_drafted":2,"sampled_chunks":2})),
        (
            2,
            json!({"documents_drafted":2,"status":"draft","sampled_chunks":2,"drafting_job":"other"}),
        ),
    ] {
        let ((raw, state, id), answers) = failed_with_answers("resume-progress").await;
        wait_unscheduled(&state).await;
        let mut header = raw
            .get_document(JOBS_COLLECTION, &id)
            .await
            .unwrap()
            .unwrap();
        header["progress"]["completed"] = json!(cursor);
        raw.replace_document(JOBS_COLLECTION, &id, header)
            .await
            .unwrap();
        raw.update_document(SPACE_TYPE_DRAFTS, SPACE, change.clone())
            .await
            .unwrap();
        let before = stored_draft_of(&raw).await;
        *answers.0.lock().unwrap() = document_answers();
        let job = resume(&state, &id).await;
        assert_eq!(job.status, JobStatus::Failed, "{cursor} {change}");
        assert!(error_text(&job).contains("restart"), "{}", error_text(&job));
        assert_eq!(answers.0.lock().unwrap().len(), 2);
        assert_eq!(stored_draft_of(&raw).await, before);
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn a_complete_draft_survives_interruption_on_either_side_of_its_last_checkpoint() {
    for cursor in [1, 2] {
        let ((raw, state, id), answers) = failed_with_answers("resume-complete").await;
        wait_unscheduled(&state).await;
        let mut header = raw
            .get_document(JOBS_COLLECTION, &id)
            .await
            .unwrap()
            .unwrap();
        *answers.0.lock().unwrap() = document_answers();
        assert_eq!(resume(&state, &id).await.status, JobStatus::Succeeded);
        wait_unscheduled(&state).await;
        let complete = stored_draft_of(&raw).await;
        assert_eq!(complete["documents_drafted"], 2);
        header["progress"]["completed"] = json!(cursor);
        raw.replace_document(JOBS_COLLECTION, &id, header)
            .await
            .unwrap();
        assert!(answers.0.lock().unwrap().is_empty());
        let again = resume(&state, &id).await;
        assert_eq!(again.status, JobStatus::Succeeded, "{}", error_text(&again));
        assert_eq!(again.progress.completed, 2);
        assert_eq!(stored_draft_of(&raw).await, complete);
        state.jobs.shutdown().await;
    }
}
