//! Model-bound job kinds (`construct.draft`, `sideviews.generate`) freeze their
//! own batch size, one document per checkpoint by default, so pause, cancel and
//! shutdown are observed per document; `construct.ingest` keeps the ingest
//! batch size.

use super::*;

#[tokio::test]
async fn model_bound_kinds_use_their_own_batch_size() {
    let state = seeded().await;
    state.jobs.set_batch_size(25);
    assert_eq!(state.jobs.batch_size_for(JobKind::ConstructIngest), 25);
    assert_eq!(state.jobs.batch_size_for(JobKind::ConstructDraft), 1);
    assert_eq!(state.jobs.batch_size_for(JobKind::SideviewsGenerate), 1);

    state.jobs.set_model_batch_size(4);
    assert_eq!(state.jobs.batch_size_for(JobKind::ConstructDraft), 4);
    assert_eq!(state.jobs.batch_size_for(JobKind::SideviewsGenerate), 4);
    assert_eq!(state.jobs.batch_size_for(JobKind::ConstructIngest), 25);

    state.jobs.set_model_batch_size(0);
    assert_eq!(state.jobs.batch_size_for(JobKind::ConstructDraft), 1);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_submitted_draft_job_checkpoints_each_document() {
    let raw = Arc::new(NativeBackend::new());
    seed_raw(&*raw).await;
    let state =
        AppState::new_shared(raw.clone()).with_completion(SeqCompletion(Mutex::new(Vec::new())));
    state.jobs.pause_worker_claims();
    state.jobs.set_batch_size(25);
    let id = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "model-batch-draft",
            JobKind::ConstructDraft,
            json!({ "space_type": "fresh", "chunks": [
                { "id": "a1", "title": "A", "text": "alpha text" },
                { "id": "b1", "title": "B", "text": "beta text" },
                { "id": "c1", "title": "C", "text": "gamma text" }
            ] }),
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    let record = state
        .jobs
        .get_raw_any("default", &id)
        .await
        .unwrap()
        .unwrap();
    match &record.body.payload {
        JobPayload::Draft { batch_size, .. } => assert_eq!(*batch_size, 1),
        other => panic!("wrong variant: {other:?}"),
    }
    state.jobs.shutdown().await;
}
