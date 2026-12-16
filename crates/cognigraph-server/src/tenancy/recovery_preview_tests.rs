//! A recovery preview of a tenant fenced by a failed recovery is refused and
//! changes nothing: not the job records, the catalog, the pending-work
//! markers, the fence or the worker. Only the apply call retries the
//! recovery, lifts the fence and resumes the queued work, once.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::isolation_tests::{Disk, corrupt_job, start, two_tenants};
use super::{CURRENT_TENANT, recover_at_startup};
use crate::jobs::{JOBS_COLLECTION, JobActor, JobKind, JobRecord, JobStatus};
use crate::state::AppState;

async fn recover(state: &AppState, body: &str) -> (StatusCode, Value) {
    let request = Request::post("/jobs/recover")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = CURRENT_TENANT
        .scope(
            "tbad".into(),
            crate::routes::admin::router()
                .with_state(state.clone())
                .oneshot(request),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

fn started(state: &AppState) -> String {
    state
        .jobs
        .metrics_text()
        .lines()
        .find(|line| line.starts_with("cognigraph_jobs_started_total"))
        .unwrap()
        .to_string()
}

/// Everything a recovery could change, as one comparable value: every row
/// of the tenant store (job headers, bodies and catalog included), the
/// pending-work markers, the fences and the worker's start count.
async fn observe(state: &AppState, store: &NativeBackend) -> Value {
    let mut documents = BTreeMap::new();
    for collection in store.list_collections().await.unwrap() {
        let rows = store
            .list_documents(&collection.name, None, None)
            .await
            .unwrap();
        documents.insert(collection.name, rows);
    }
    json!({
        "documents": documents,
        "markers": state.auth.as_ref().unwrap().pending_work().await.unwrap(),
        "fenced": state.tenant_recovery.failed(),
        "job_health": state.jobs.health().err(),
        "started": started(state),
    })
}

async fn record(state: &AppState, incarnation: &str, id: &str) -> JobRecord {
    state.jobs.get("tbad", incarnation, id).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preview_of_a_fenced_tenant_is_refused_and_changes_nothing() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, _) = two_tenants(&control, &disk).await;

    // Work queued before the restart, which a successful recovery resumes.
    disk.store("tbad")
        .create_document(
            "space_types",
            json!({"_key": "pharma", "id": "pharma", "entities": [], "relation_rules": []}),
        )
        .await
        .unwrap();
    let before_restart = start(&control, &disk).await;
    before_restart.jobs.pause_worker_claims();
    let id = before_restart
        .jobs
        .submit(
            before_restart.clone(),
            "tbad".into(),
            bad.clone(),
            JobActor::request(None),
            "preview-queued",
            JobKind::ConstructEvaluate,
            json!({"space_type": "pharma", "eval": {"space_id": "pharma", "expected": [], "forbidden": []}}),
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    before_restart.jobs.shutdown().await;

    // A record that cannot be read fences the tenant at startup; the
    // operator then repairs it.
    corrupt_job(&disk).await;
    let state = start(&control, &disk).await;
    recover_at_startup(&state).await.unwrap();
    assert_eq!(state.tenant_recovery.failed(), ["tbad"]);
    let store = disk.store("tbad");
    store
        .delete_document(JOBS_COLLECTION, "broken")
        .await
        .unwrap();

    let before = observe(&state, &store).await;
    assert_eq!(before["markers"], json!(["tbad"]), "{before}");
    let (status, body) = recover(&state, r#"{"dry_run": true}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"].as_str().unwrap_or_default();
    assert!(
        message.contains("fenced") && message.contains("dry_run"),
        "{message}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(observe(&state, &store).await, before);
    assert_eq!(record(&state, &bad, &id).await.status, JobStatus::Queued);

    // Apply retries the recovery, lifts the fence and runs the job once.
    let (status, body) = recover(&state, "{}").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(state.tenant_recovery.failed().is_empty());
    state.jobs.health().unwrap();
    let mut job = record(&state, &bad, &id).await;
    for _ in 0..1000 {
        if job.status.terminal() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        job = record(&state, &bad, &id).await;
    }
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let starts = |job: &JobRecord| {
        job.events
            .iter()
            .filter(|event| event.event == "started")
            .count()
    };
    assert_eq!(starts(&job), 1, "{:?}", job.events);
    assert_eq!(started(&state), "cognigraph_jobs_started_total 1");

    // A second apply finds nothing left to do and starts nothing.
    let (status, body) = recover(&state, "{}").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 0, "{body}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(starts(&record(&state, &bad, &id).await), 1);
    assert_eq!(started(&state), "cognigraph_jobs_started_total 1");
    state.jobs.shutdown().await;
}
