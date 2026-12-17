//! Job record storage: the frozen input and execution payload are stored once,
//! checkpoints rewrite only the mutable header, and startup scans read
//! headers rather than bodies.

use super::*;
use crate::test_counting::CountingBackend;

const BODIES: &str = "_cognigraph_job_bodies";

/// About 4 KiB of text per chunk, so 60 chunks are roughly 250 KiB of input.
fn large_ingest_input(tag: &str, chunks: usize) -> Value {
    let filler = "lorem ipsum ".repeat(340);
    json!({
        "space_type": "pharma",
        "chunks": (0..chunks)
            .map(|index| json!({
                "id": format!("{tag}-{index}"),
                "text": format!("Meridian supplies Compound X. {filler}"),
            }))
            .collect::<Vec<_>>(),
    })
}

async fn counted() -> (Arc<CountingBackend>, AppState) {
    let raw = Arc::new(CountingBackend::default());
    seed_raw(&*raw).await;
    let state = AppState::new_shared(raw.clone());
    (raw, state)
}

async fn submit(state: &AppState, key: &str, input: Value) -> String {
    state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            key,
            JobKind::ConstructIngest,
            input,
        )
        .await
        .unwrap()
        .job
        .header
        .id
}

/// Waits on the stored status without going through the counted store, so
/// the wait itself adds no reads.
async fn wait_stored_terminal(raw: &CountingBackend, id: &str) -> Value {
    for _ in 0..2_000 {
        let stored = raw
            .inner
            .get_document(JOBS_COLLECTION, id)
            .await
            .unwrap()
            .unwrap();
        if matches!(
            stored["status"].as_str(),
            Some("succeeded" | "failed" | "canceled")
        ) {
            return stored;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    panic!("job did not finish")
}

#[tokio::test]
async fn checkpoints_rewrite_only_the_header_and_the_body_is_stored_once() {
    let (raw, state) = counted().await;
    let input = large_ingest_input("ckpt", 60);
    let input_bytes = serde_json::to_vec(&input).unwrap().len();
    let id = submit(&state, "ckpt-r1", input).await;
    let stored = wait_stored_terminal(&raw, &id).await;
    assert_eq!(stored["status"], "succeeded");
    assert_eq!(stored["progress"]["completed"], 60);

    let bodies = raw.writes(BODIES);
    assert_eq!(bodies.len(), 1, "the frozen body is written exactly once");
    assert!(bodies[0] > input_bytes);
    let headers = raw.writes(JOBS_COLLECTION);
    assert!(
        headers.len() >= 4,
        "submission, start, checkpoints and finish all write"
    );
    assert!(
        headers.iter().all(|bytes| *bytes < 16 * 1024),
        "every job record write is header-sized: {headers:?} for {input_bytes} input bytes"
    );
    assert!(
        raw.reads(BODIES).documents <= 1,
        "the worker reads the frozen body once, not per step"
    );
    assert!(
        raw.reads(JOBS_COLLECTION).bytes < 128 * 1024,
        "claims and checkpoints read headers only: {:?}",
        raw.reads(JOBS_COLLECTION)
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn recovery_reconciliation_and_idle_check_read_no_terminal_bodies() {
    let (raw, state) = counted().await;
    state.jobs.pause_worker_claims();
    let mut ids = Vec::new();
    for index in 0..24 {
        ids.push(
            submit(
                &state,
                &format!("bulk-r{index}"),
                large_ingest_input("bulk", 60),
            )
            .await,
        );
    }
    for id in &ids {
        let mut job = state.jobs.get_raw("default", id).await.unwrap().unwrap();
        job.status = JobStatus::Succeeded;
        job.progress.phase = "succeeded".into();
        job.finished_at_ms = Some(now_millis());
        state.jobs.save_raw("default", &job).await.unwrap();
    }
    wait_unscheduled(&state).await;
    let stored_body_bytes: usize = raw.writes(BODIES).iter().sum();
    assert!(
        stored_body_bytes > 8 * 1024 * 1024,
        "the store holds large frozen bodies: {stored_body_bytes}"
    );

    raw.reset();
    let recovered = state
        .jobs
        .recover_tenant(state.clone(), "default".into(), "default".into())
        .await
        .unwrap();
    assert_eq!(recovered, 0);
    let _pause = state
        .jobs
        .pause_tenant_if_idle("default", "default")
        .await
        .unwrap()
        .unwrap();
    let mut cursor = None;
    loop {
        let result = state
            .jobs
            .reconcile("default", "default", true, 5, cursor.as_deref())
            .await
            .unwrap();
        match result.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(
        raw.reads(BODIES).documents,
        0,
        "terminal jobs never load their frozen body"
    );
    let jobs = raw.reads(JOBS_COLLECTION);
    assert!(
        jobs.bytes < 512 * 1024,
        "recovery, the idle check and reconciliation read {} bytes of job records for \
         {stored_body_bytes} bytes of stored bodies",
        jobs.bytes
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn legacy_inline_record_stays_readable_and_moves_its_body_on_first_write() {
    let (raw, state) = counted().await;
    state.jobs.pause_worker_claims();
    let input = ingest_input("Meridian supplies Compound X.");
    let id = submit(&state, "legacy-r1", input.clone()).await;
    let job = state.jobs.get_raw("default", &id).await.unwrap().unwrap();
    let mut inline = serde_json::to_value(&job).unwrap();
    inline["_key"] = json!(id);
    inline["_execution"]["extra"] = json!({"future":[1,"two"]});
    let frozen = inline["_execution"].clone();
    assert!(inline.get("_execution").is_some());
    raw.inner
        .replace_document(JOBS_COLLECTION, &id, inline)
        .await
        .unwrap();
    let _ = raw.inner.delete_document(BODIES, &id).await;

    let read = state.jobs.get("default", "default", &id).await.unwrap();
    assert_eq!(read.public_value()["input"], input);
    state.jobs.save_raw("default", &read).await.unwrap();
    assert_eq!(
        raw.inner.get_document(BODIES, &id).await.unwrap().unwrap()["_execution"],
        frozen
    );

    state.jobs.shutdown().await;
    let state = AppState::new_shared(raw.clone());
    assert_eq!(
        state
            .jobs
            .recover_tenant(state.clone(), "default".into(), "default".into())
            .await
            .unwrap(),
        1
    );
    let stored = wait_stored_terminal(&raw, &id).await;
    assert_eq!(stored["status"], "succeeded");
    assert!(stored.get("_execution").is_none(), "{stored}");
    assert!(stored.get("input").is_none(), "{stored}");
    let body = raw.inner.get_document(BODIES, &id).await.unwrap().unwrap();
    assert_eq!(body["input"], input);
    assert!(body.get("_execution").is_some());
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn archived_job_keeps_its_input_through_the_shared_body() {
    let (raw, state) = counted().await;
    let input = ingest_input("Meridian supplies Compound X.");
    let id = submit(&state, "archive-body-r1", input.clone()).await;
    wait_stored_terminal(&raw, &id).await;
    let applied = state
        .jobs
        .archive_terminal(
            "default",
            "default",
            JobActor::request(None),
            Some(now_millis() + 1),
            Some(10),
            None,
            false,
            Some("retention policy".into()),
        )
        .await
        .unwrap();
    assert_eq!(applied.archived, 1);
    let archived = raw
        .inner
        .get_document(JOB_ARCHIVE_COLLECTION, &id)
        .await
        .unwrap()
        .unwrap();
    assert!(archived.get("_execution").is_none(), "{archived}");
    let read = state.jobs.get("default", "default", &id).await.unwrap();
    assert_eq!(read.public_value()["input"], input);
    assert_eq!(raw.writes(BODIES).len(), 1);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn snapshot_restores_split_records_but_cannot_swap_a_body_alone() {
    let (raw, state) = counted().await;
    let input = ingest_input("Meridian supplies Compound X.");
    let id = submit(&state, "snapshot-body-r1", input.clone()).await;
    wait_stored_terminal(&raw, &id).await;
    wait_unscheduled(&state).await;

    let exported = raw.inner.export_snapshot().await.unwrap();
    assert!(
        exported
            .pointer(&format!("/collections/{BODIES}/documents/{id}/_execution"))
            .is_some()
    );
    state
        .promotions
        .import_snapshot("default", "default", exported)
        .await
        .expect("an exported store with split job records imports whole");

    let stored = raw.inner.get_document(BODIES, &id).await.unwrap().unwrap();
    let mut swapped = stored.clone();
    swapped["input"] = json!({"space_type": "pharma", "chunks": []});
    let refused = state
        .promotions
        .import_snapshot(
            "default",
            "default",
            json!({"collections": {BODIES: {"type": "document", "documents": {&id: swapped}}}}),
        )
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("frozen body"), "{refused}");
    assert_eq!(
        raw.inner.get_document(BODIES, &id).await.unwrap().unwrap()["input"],
        input
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn reconciliation_still_refuses_a_terminal_header_of_an_unknown_generation() {
    let (raw, state) = counted().await;
    let id = submit(
        &state,
        "generation-r1",
        ingest_input("Meridian supplies Compound X."),
    )
    .await;
    let mut stored = wait_stored_terminal(&raw, &id).await;
    wait_unscheduled(&state).await;
    stored["schema_version"] = json!(2);
    raw.inner
        .replace_document(JOBS_COLLECTION, &id, stored.clone())
        .await
        .unwrap();
    raw.reset();
    let refused = state
        .jobs
        .reconcile("default", "default", true, 10, None)
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("unsupported schema/payload generation"),
        "{refused}"
    );
    assert_eq!(raw.reads(BODIES).documents, 0);

    stored["schema_version"] = json!(1);
    stored["result"] = json!({"artifact_consumption": {}});
    raw.inner
        .replace_document(JOBS_COLLECTION, &id, stored)
        .await
        .unwrap();
    let refused = state
        .jobs
        .reconcile("default", "default", true, 10, None)
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("consumption receipt"),
        "{refused}"
    );
    state.jobs.shutdown().await;
}
