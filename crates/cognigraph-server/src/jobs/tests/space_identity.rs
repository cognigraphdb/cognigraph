//! Durable ingestion writes under the space it was submitted for: a stored
//! space type whose embedded `id` differs from its key is refused at
//! submission, and a frozen payload naming another space fails before any
//! write, on the first run as on a retry or after recovery.

use super::*;

async fn evidence_snapshot(state: &AppState) -> Value {
    let mut snapshot = serde_json::Map::new();
    for collection in ["chunks", "mentions", "facts", "fact_semantics"] {
        let mut rows = state
            .backend
            .list_documents(collection, None, None)
            .await
            .unwrap_or_default();
        rows.sort_by(|a, b| a["_key"].to_string().cmp(&b["_key"].to_string()));
        snapshot.insert(collection.into(), Value::Array(rows));
    }
    Value::Object(snapshot)
}

fn space_named(key: &str, id: &str) -> Value {
    json!({
        "_key": key,
        "id": id,
        "entities": [
            {"name": "Meridian", "type": "org"},
            {"name": "Compound X", "type": "compound"}
        ],
        "relation_rules": [{
            "source": "Meridian",
            "relation": "SUPPLIES",
            "target": "Compound X",
            "when_any": ["meridian supplies compound x"]
        }]
    })
}

async fn submit_ingest(
    state: &AppState,
    key: &str,
    space: &str,
) -> Result<String, CogniGraphError> {
    state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            key,
            JobKind::ConstructIngest,
            json!({
                "space_type": space,
                "chunks": [{"id": "c1", "text": "Nothing about suppliers any more."}]
            }),
        )
        .await
        .map(|submission| submission.job.header.id)
}

/// `pharma` holding chunk `c1` with one grounded fact.
async fn grounded_pharma() -> AppState {
    let state = seeded().await;
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "identity-seed",
            JobKind::ConstructIngest,
            ingest_input("Meridian supplies Compound X."),
        )
        .await
        .unwrap();
    let seeded = wait_terminal(&state, &submission.job.header.id).await;
    assert_eq!(seeded.status, JobStatus::Succeeded);
    assert_eq!(seeded.progress.facts_grounded, 1);
    state
}

#[tokio::test]
async fn submission_refuses_a_stored_space_whose_id_names_another_space() {
    let state = grounded_pharma().await;
    state
        .managed_backend
        .create_document("space_types", space_named("alpha", "pharma"))
        .await
        .unwrap();
    let before = evidence_snapshot(&state).await;

    let refused = submit_ingest(&state, "identity-stored", "alpha").await;

    let error = refused.expect_err("a mismatched stored space is refused");
    assert!(error.to_string().contains("alpha"), "{error}");
    wait_unscheduled(&state).await;
    assert_eq!(before, evidence_snapshot(&state).await);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_frozen_payload_naming_another_space_fails_before_writing() {
    let state = grounded_pharma().await;
    state
        .managed_backend
        .create_document("space_types", space_named("alpha", "alpha"))
        .await
        .unwrap();
    state.jobs.pause_worker_claims();
    let id = submit_ingest(&state, "identity-frozen", "alpha")
        .await
        .unwrap();
    wait_unscheduled(&state).await;

    // A job frozen before submission checked the identity.
    let mut job = state.jobs.get("default", "default", &id).await.unwrap();
    let mut body = (*job.body).clone();
    match &mut body.payload {
        JobPayload::Ingest { space_type, .. } => space_type.id = "pharma".into(),
        other => panic!("unexpected payload {other:?}"),
    }
    job.body = Arc::new(body);
    job.body_stored = false;
    state.jobs.save_raw("default", &job).await.unwrap();
    let before = evidence_snapshot(&state).await;

    state.jobs.resume_worker_claims();
    state
        .jobs
        .recover_tenant(state.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    let finished = wait_terminal(&state, &id).await;

    assert_eq!(finished.status, JobStatus::Failed);
    let message = finished.error.as_ref().unwrap()["message"].to_string();
    assert!(message.contains("pharma"), "{message}");
    assert_eq!(finished.progress.completed, 0);
    assert_eq!(before, evidence_snapshot(&state).await);
    state.jobs.shutdown().await;
}
