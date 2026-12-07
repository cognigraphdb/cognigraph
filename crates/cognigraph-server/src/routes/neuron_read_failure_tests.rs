//! A failed or malformed read in the neuron routes is an error, never an
//! empty answer with status 200. Only a collection that does not exist yet
//! reads as empty. The neuron list has a default and a maximum page size.

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use cognigraph_core::GraphBackend;
use cognigraph_embeddings::completion::CompletionProvider;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::state::AppState;
use crate::test_faults::FaultyBackend;

const SPACE: &str = "reads";

fn neuron(key: &str, kind: &str, status: &str, triggers: &[&str]) -> Value {
    json!({
        "_key": key, "id": key, "type": kind, "status": status, "space_type": SPACE,
        "confidence": 0.9, "evidence": ["Nimbus hosts DataCloud"],
        "source": "Nimbus", "relation": "HOSTS", "target": "DataCloud", "triggers": triggers,
    })
}

/// A space whose one chunk grounds `Nimbus HOSTS DataCloud`, which an
/// accepted blocker holds back, and one proposed hint awaiting review.
async fn setup() -> (AppState, Arc<FaultyBackend>) {
    let backend = Arc::new(FaultyBackend::default());
    backend
        .inner
        .import_snapshot(&json!({"collections": {
            "space_types": {"type": "document", "documents": {SPACE: {
                "_key": SPACE, "id": SPACE,
                "entities": [{"name": "Nimbus", "type": "org"}, {"name": "DataCloud", "type": "platform"}],
                "relation_rules": [{"source": "Nimbus", "relation": "HOSTS", "target": "DataCloud",
                                    "when_any": ["hosts"]}]}}},
            "review_policies": {"type": "document", "documents": {SPACE: {
                "_key": SPACE, "injection_suite_passed": true, "sampling_rate": 1.0,
                "auto_accept": {"kinds": [], "min_confidence": 0.9, "qualified_judges": ["reads-judge"]}}}},
            "chunks": {"type": "document", "documents": {"c1": {
                "_key": "c1", "space_id": SPACE, "text": "Nimbus hosts DataCloud. A recall followed."}}},
            "neurons": {"type": "document", "documents": {
                "b1": neuron("b1", "relation_blocker", "accepted", &["recall"]),
                "h1": neuron("h1", "relation_hint", "proposed", &["runs"]),
            }},
        }}))
        .await
        .unwrap();
    let mut state = AppState::new_shared(backend.clone());
    state.judge = Some(Arc::new(AcceptingJudge));
    (state, backend)
}

struct AcceptingJudge;

#[async_trait::async_trait]
impl CompletionProvider for AcceptingJudge {
    fn model_name(&self) -> &str {
        "reads-judge"
    }
    async fn complete_json(&self, _: &str, _: &str, schema: &Value) -> anyhow::Result<Value> {
        if schema["properties"].get("tainted").is_some() {
            return Ok(json!({"tainted": false, "confidence": 1.0, "reasoning": "clean"}));
        }
        Ok(json!({"verdict": "reject", "confidence": 0.99,
                  "reasoning": "no matching chunks", "concerns": []}))
    }
}

fn app(state: AppState) -> Router {
    Router::new()
        .nest("/api/neurons", super::neurons::router())
        .nest("/api/construct", super::construct::router())
        .with_state(state)
}

async fn call(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 10_000_000)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn get(app: &Router, path: &str) -> (StatusCode, Value) {
    call(app, Request::get(path).body(Body::empty()).unwrap()).await
}

async fn review(app: &Router) -> (StatusCode, Value) {
    call(
        app,
        Request::post("/api/construct/review")
            .header("content-type", "application/json")
            .body(Body::from(json!({"space_type": SPACE}).to_string()))
            .unwrap(),
    )
    .await
}

fn assert_outage(status: StatusCode, body: &Value) {
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains("synthetic outage"), "{body}");
}

const GRADUATION: &str = "/api/neurons/graduation?space_type=reads";
const LIST: &str = "/api/neurons?space_type=reads";

#[tokio::test]
async fn graduation_refuses_a_failed_chunk_or_neuron_read() {
    let (state, backend) = setup().await;
    let app = app(state);
    // With every read working, the blocker holds its fact back: no candidate.
    let (status, body) = get(&app, GRADUATION).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["candidates"], json!([]), "{body}");

    backend.fail_lists("chunks");
    let (status, body) = get(&app, GRADUATION).await;
    assert_outage(status, &body);

    let (state, backend) = setup().await;
    backend.fail_lists("neurons");
    let (status, body) = get(&self::app(state), GRADUATION).await;
    assert_outage(status, &body);
}

#[tokio::test]
async fn graduation_refuses_a_malformed_chunk_or_neuron() {
    let (state, backend) = setup().await;
    backend
        .inner
        .create_document("chunks", json!({"_key": "c2", "space_id": SPACE}))
        .await
        .unwrap();
    let (status, body) = get(&app(state), GRADUATION).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains("c2"), "{body}");

    let (state, backend) = setup().await;
    let mut broken = neuron("b2", "relation_blocker", "accepted", &["recall"]);
    broken["type"] = json!("no_such_kind");
    backend
        .inner
        .create_document("neurons", broken)
        .await
        .unwrap();
    let (status, body) = get(&app(state), GRADUATION).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains("b2"), "{body}");
}

#[tokio::test]
async fn graduation_reads_missing_collections_as_empty() {
    let backend = Arc::new(FaultyBackend::default());
    backend
        .inner
        .import_snapshot(&json!({"collections": {
            "space_types": {"type": "document", "documents": {SPACE: {
                "_key": SPACE, "id": SPACE, "entities": [], "relation_rules": []}}},
        }}))
        .await
        .unwrap();
    let (status, body) = get(&app(AppState::new_shared(backend)), GRADUATION).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["candidates"], json!([]), "{body}");
}

#[tokio::test]
async fn review_refuses_a_failed_read_and_judges_nothing() {
    for collection in ["chunks", "neurons"] {
        let (state, backend) = setup().await;
        backend.fail_lists(collection);
        let (status, body) = review(&app(state)).await;
        assert_outage(status, &body);
        let hint = backend.inner.get_document("neurons", "h1").await.unwrap();
        assert!(hint.unwrap().get("judge_verdict").is_none(), "{collection}");
    }
}

#[tokio::test]
async fn review_refuses_a_malformed_chunk_or_proposal() {
    let (state, backend) = setup().await;
    backend
        .inner
        .create_document(
            "chunks",
            json!({"_key": "c2", "space_id": SPACE, "text": 7}),
        )
        .await
        .unwrap();
    let (status, body) = review(&app(state)).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains("c2"), "{body}");
    let hint = backend.inner.get_document("neurons", "h1").await.unwrap();
    assert!(hint.unwrap().get("judge_verdict").is_none());

    let (state, backend) = setup().await;
    let mut broken = neuron("h2", "relation_hint", "proposed", &["runs"]);
    broken["confidence"] = json!("high");
    backend
        .inner
        .create_document("neurons", broken)
        .await
        .unwrap();
    let (status, body) = review(&app(state)).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains("h2"), "{body}");
}

#[tokio::test]
async fn the_neuron_list_refuses_a_failed_read() {
    let (state, backend) = setup().await;
    backend.fail_lists("neurons");
    let (status, body) = get(&app(state), LIST).await;
    assert_outage(status, &body);

    let empty = Arc::new(FaultyBackend::default());
    let (status, body) = get(&app(AppState::new_shared(empty)), LIST).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["neurons"], json!([]), "{body}");
}

#[tokio::test]
async fn the_neuron_list_has_a_default_and_a_maximum_page() {
    let (state, backend) = setup().await;
    for index in 0..150 {
        backend
            .inner
            .create_document(
                "neurons",
                neuron(
                    &format!("p{index:03}"),
                    "relation_hint",
                    "proposed",
                    &["runs"],
                ),
            )
            .await
            .unwrap();
    }
    let app = app(state);
    let (status, body) = get(&app, LIST).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 100, "{body}");
    assert_eq!(body["limit"], 100, "{body}");
    assert_eq!(body["has_more"], true, "{body}");

    let (status, body) = get(&app, &format!("{LIST}&limit=1000")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 152, "{body}");
    assert_eq!(body["has_more"], false, "{body}");

    let (status, body) = get(&app, &format!("{LIST}&limit=100&offset=100")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 52, "{body}");
    assert_eq!(body["has_more"], false, "{body}");

    for limit in [0, 1001] {
        let (status, body) = get(&app, &format!("{LIST}&limit={limit}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{limit}: {body}");
        assert!(body.to_string().contains("`limit`"), "{body}");
    }
}
