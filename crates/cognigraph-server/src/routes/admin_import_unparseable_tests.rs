//! A governed document of a snapshot that does not parse is the caller's
//! mistake: the import answers 400, names the document by collection and key,
//! quotes nothing it holds and stores nothing. A stored record it depends on
//! stays the server's problem (503).

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::jobs::{JOB_ARCHIVE_COLLECTION, JOB_BODIES_COLLECTION, JOBS_COLLECTION};

const SECRET: &str = "Meridian pays 41 million, expected in March";

async fn import(state: &AppState, snapshot: &Value) -> (StatusCode, String) {
    let app = router().with_state(state.clone()).layer(Extension(User {
        username: "admin".into(),
        role: Role::Admin,
        tenant: "default".into(),
        key: "admin".into(),
    }));
    let request = Request::post("/import")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(snapshot).unwrap()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    (status, body["error"].as_str().unwrap_or_default().into())
}

/// The import is refused for `collection/key` with `problem`, stores neither
/// the document nor the ordinary one beside it, and leaves the tenant able to
/// import.
async fn assert_refused(
    state: &AppState,
    mut snapshot: Value,
    collection: &str,
    key: &str,
    problem: &str,
) {
    snapshot["collections"]["notes"] =
        json!({"type": "document", "documents": {"beside": {"text": "fine"}}});
    let before = state.backend.export_snapshot().await.unwrap();
    let (status, error) = import(state, &snapshot).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{collection}: {error}");
    assert!(
        error.ends_with(&format!(
            "snapshot document `{collection}/{key}` does not parse: {problem}"
        )),
        "{collection}: {error}"
    );
    assert!(!error.contains("Meridian"), "{error}");
    let after = state.backend.export_snapshot().await.unwrap();
    for (name, entry) in after["collections"].as_object().unwrap() {
        // The import may create its own empty collections.
        let documents = &entry["documents"];
        assert!(
            before["collections"][name]["documents"] == *documents
                || documents.as_object().unwrap().is_empty(),
            "{collection}: `{name}` changed"
        );
    }
    assert!(state.promotions.health().is_ok(), "{collection}");
    let (status, error) = import(
        state,
        &json!({"collections": {"later": {"type": "document", "documents": {"x": {}}}}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{collection}: {error}");
}

/// A snapshot with the finished job of `state`, header and body.
async fn finished_job(state: &AppState) -> (String, Value) {
    let id = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            crate::jobs::JobActor::request(None),
            "unparseable-import",
            crate::jobs::JobKind::ConstructEvaluate,
            json!({
                "space_type": "snapshot-probe",
                "eval": {"space_id": "snapshot-probe", "expected": [], "forbidden": []}
            }),
        )
        .await
        .unwrap()
        .job
        .id
        .clone();
    for _ in 0..500 {
        let job = state.jobs.get("default", "default", &id).await.unwrap();
        if job.status == crate::jobs::JobStatus::Succeeded {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let exported = state.backend.export_snapshot().await.unwrap();
    let part = |name: &str| exported["collections"][name].clone();
    let snapshot = json!({"collections": {
        JOBS_COLLECTION: part(JOBS_COLLECTION),
        JOB_BODIES_COLLECTION: part(JOB_BODIES_COLLECTION),
    }});
    assert!(snapshot["collections"][JOBS_COLLECTION]["documents"][&id].is_object());
    (id, snapshot)
}

#[tokio::test]
async fn every_governed_collection_names_the_document() {
    for collection in [
        "_cognigraph_evaluation_evidence",
        "_cognigraph_promotion_decisions",
        "_cognigraph_governance_keys",
        "_cognigraph_governance_key_revocations",
        "_cognigraph_promotion_policy_revisions",
        "_cognigraph_promotion_policy_approvals",
        "_cognigraph_artifact_attestations",
        "_cognigraph_semantic_repair_revisions",
        "_cognigraph_semantic_repair_reviews",
        "_cognigraph_semantic_repair_generations",
        "_cognigraph_semantic_repair_deployment_decisions",
        JOBS_COLLECTION,
        JOB_ARCHIVE_COLLECTION,
    ] {
        let state = AppState::new(NativeBackend::new());
        for (document, problem) in [
            (
                json!({"_key": "broken", "schema_version": SECRET}),
                "invalid type: string, expected u32",
            ),
            (json!({"schema_version": 1}), "missing field `"),
        ] {
            let snapshot = json!({"collections": {
                collection: {"type": "document", "documents": {"broken": document}}
            }});
            if problem.ends_with('`') {
                let (status, error) = import(&state, &snapshot).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{collection}: {error}");
                let named = format!("`{collection}/broken` does not parse: {problem}");
                assert!(error.contains(&named), "{collection}: {error}");
            } else {
                assert_refused(&state, snapshot, collection, "broken", problem).await;
            }
        }
        state.jobs.shutdown().await;
    }
}

/// A job is two documents, and the one that does not parse is named: the
/// header, hot or archived, the body, or a record that still has both.
#[tokio::test]
async fn a_job_names_its_header_or_its_body() {
    let source = AppState::new(NativeBackend::new());
    let (id, whole) = finished_job(&source).await;
    source.jobs.shutdown().await;
    let header = whole["collections"][JOBS_COLLECTION]["documents"][&id].clone();
    let body = whole["collections"][JOB_BODIES_COLLECTION]["documents"][&id].clone();
    let state = AppState::new(NativeBackend::new());
    let text = "invalid type: string, expected u32";

    for collection in [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION] {
        let snapshot = |header: &Value, body: &Value| {
            json!({"collections": {
                collection: {"type": "document", "documents": {&id: header}},
                JOB_BODIES_COLLECTION: {"type": "document", "documents": {&id: body}},
            }})
        };
        let mut damaged = header.clone();
        damaged["attempt"] = json!(SECRET);
        assert_refused(&state, snapshot(&damaged, &body), collection, &id, text).await;
        // A status that is none is not a job still running.
        let mut unknown = header.clone();
        unknown["status"] = json!(SECRET);
        let (status, error) = import(&state, &snapshot(&unknown, &body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert!(
            error.contains("does not parse: unknown variant") && !error.contains("Meridian"),
            "{error}"
        );
    }

    let with_body = |body: Value| {
        json!({"collections": {
            JOBS_COLLECTION: {"type": "document", "documents": {&id: header}},
            JOB_BODIES_COLLECTION: {"type": "document", "documents": {&id: body}},
        }})
    };
    let mut damaged = body.clone();
    damaged["_execution"] = json!(SECRET);
    let (status, error) = import(&state, &with_body(damaged)).await;
    let named = format!("snapshot document `{JOB_BODIES_COLLECTION}/{id}` does not parse: ");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert!(
        error.contains(&named) && !error.contains("Meridian"),
        "{error}"
    );
    for field in ["input", "_execution"] {
        let mut damaged = body.clone();
        damaged.as_object_mut().unwrap().remove(field);
        let missing = format!("missing field `{field}`");
        let snapshot = with_body(damaged);
        assert_refused(&state, snapshot, JOB_BODIES_COLLECTION, &id, &missing).await;
    }

    // A record from before the split holds its body itself.
    let mut inline = header.clone();
    inline["input"] = body["input"].clone();
    inline["_execution"] = json!(SECRET);
    let (status, error) = import(
        &state,
        &json!({"collections": {
            JOBS_COLLECTION: {"type": "document", "documents": {&id: inline}},
        }}),
    )
    .await;
    let named = format!("snapshot document `{JOBS_COLLECTION}/{id}` does not parse: ");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert!(
        error.contains(&named) && !error.contains("Meridian"),
        "{error}"
    );

    // Such a record does not need the body beside it, which is read all the
    // same: it would be stored.
    let mut inline = header.clone();
    inline["input"] = body["input"].clone();
    inline["_execution"] = body["_execution"].clone();
    let snapshot = json!({"collections": {
        JOBS_COLLECTION: {"type": "document", "documents": {&id: inline}},
        JOB_BODIES_COLLECTION: {"type": "document", "documents": {&id: {"_key": id}}},
    }});
    let missing = "missing field `input`";
    assert_refused(&state, snapshot, JOB_BODIES_COLLECTION, &id, missing).await;

    // Whole, it imports.
    let (status, error) = import(&state, &whole).await;
    assert_eq!(status, StatusCode::OK, "{error}");
    state.jobs.shutdown().await;
}

/// A body without its header is read by nothing yet, but by the header that
/// may follow, so it is checked as well.
#[tokio::test]
async fn a_body_that_arrives_alone_is_named() {
    let state = AppState::new(NativeBackend::new());
    for (body, problem) in [
        (json!({"_key": "broken"}), "missing field `input`"),
        (
            json!({"_key": "broken", "input": {"text": SECRET}}),
            "missing field `_execution`",
        ),
    ] {
        let snapshot = json!({"collections": {
            JOB_BODIES_COLLECTION: {"type": "document", "documents": {"broken": body}}
        }});
        assert_refused(&state, snapshot, JOB_BODIES_COLLECTION, "broken", problem).await;
    }
    state.jobs.shutdown().await;
}

/// A header that arrives without its body is joined with the stored one. When
/// that does not parse, the snapshot is not at fault.
#[tokio::test]
async fn a_stored_body_that_does_not_parse_stays_unreadable() {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(raw.clone());
    let (id, whole) = finished_job(&state).await;
    for damaged in [
        json!({"_key": id, "input": {}, "_execution": SECRET}),
        json!({"_key": id, "input": {"text": SECRET}}),
    ] {
        raw.replace_document(JOB_BODIES_COLLECTION, &id, damaged)
            .await
            .unwrap();
        let mut headers = whole.clone();
        let collections = headers["collections"].as_object_mut().unwrap();
        collections.remove(JOB_BODIES_COLLECTION);
        let (status, error) = import(&state, &headers).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{error}");
        let named = format!("stored record `{JOB_BODIES_COLLECTION}/{id}` does not parse: ");
        assert!(
            error.contains(&named) && !error.contains("Meridian"),
            "{error}"
        );
    }
    state.jobs.shutdown().await;
}
