//! Scripts take their slots from the number CGQL queries run under: beyond it
//! they wait, and a slot is free when its script has really stopped.
//!
//! The runtime has two workers, and every wait is a sleep of the test thread:
//! a runtime timer cannot fire while a script holds a worker, which is the
//! failure these tests are for.

use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_auth::Role;
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::cgql_runner::CgqlSlots;

/// Runs until something stops it.
const ENDLESS: &str = "while true do end";

async fn state(time_budget_ms: u64, slots: usize) -> AppState {
    let mut state = AppState::new(NativeBackend::new());
    state.cgql_budget = ExecutionBudget {
        time_budget_ms: Some(time_budget_ms),
        ..ExecutionBudget::unlimited()
    };
    state.cgql_slots = CgqlSlots::new(slots, None);
    state.lua_instruction_limit = None;
    state
        .backend
        .create_document("notes", json!({"_key": "n", "n": 1}))
        .await
        .unwrap();
    state
}

/// The routes as an editor calls them.
fn app(state: &AppState) -> Router {
    Router::new()
        .nest("/health", crate::routes::health::router())
        .nest("/api/lua", router())
        .nest("/api/search", crate::routes::search::router())
        .layer(Extension(User {
            key: "editor".into(),
            username: "editor".into(),
            role: Role::Editor,
            tenant: "default".into(),
        }))
        .with_state(state.clone())
}

async fn send(app: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn post(uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn script(text: &str) -> Request<Body> {
    post("/api/lua/execute", json!({ "script": text }))
}

fn wait_until(what: &str, condition: impl Fn() -> bool) -> Duration {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
    started.elapsed()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eight_scripts_run_two_at_a_time_and_health_answers_meanwhile() {
    const BUDGET: Duration = Duration::from_millis(400);
    let state = state(BUDGET.as_millis() as u64, 2).await;
    let app = app(&state);
    let started = Instant::now();
    let scripts: Vec<_> = (0..8)
        .map(|_| tokio::spawn(send(app.clone(), script(ENDLESS))))
        .collect();
    std::thread::sleep(BUDGET / 2);
    assert_eq!(state.cgql_slots.free(), 0);
    let asked = Instant::now();
    let health = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let (status, _) = tokio::spawn(send(app, health)).await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(asked.elapsed() < Duration::from_secs(1));

    for running in scripts {
        let (status, body) = running.await.unwrap();
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["code"], "lua_limit_exceeded", "{body}");
        // Each had its whole budget: waiting for the slot did not use it up.
        assert!(
            body["error"].as_str().unwrap().contains("time budget"),
            "{body}"
        );
    }
    // Four turns of two. More at a time would be done sooner.
    assert!(
        started.elapsed() >= BUDGET * 4 - Duration::from_millis(100),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(state.cgql_slots.free(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_runs_its_queries_in_its_own_slot_and_shares_the_number_with_queries() {
    let state = state(2_000, 1).await;
    let app = app(&state);
    let reading = r#"
        local seen = 0
        for _ = 1, 20 do
            seen = seen + #graph.query("FOR n IN notes RETURN n.n")
        end
        graph.query("INSERT { n: 2 } INTO notes")
        return seen"#;
    // More scripts than slots, each with queries of its own.
    let scripts: Vec<_> = (0..4)
        .map(|_| tokio::spawn(send(app.clone(), script(reading))))
        .collect();
    for running in scripts {
        let (status, body) = running.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(state.cgql_slots.free(), 1);

    // A query of the HTTP route waits for a script, and is then answered.
    let running = tokio::spawn(send(app.clone(), script(ENDLESS)));
    wait_until("the script starts", || state.cgql_slots.free() == 0);
    let query = tokio::spawn(send(
        app,
        post("/api/search/query", json!({ "query": "RETURN 1" })),
    ));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!query.is_finished());
    assert_eq!(running.await.unwrap().0, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, body) = query.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"], json!([1]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_request_keeps_its_slot_until_the_script_has_stopped() {
    let state = state(120_000, 1).await;
    let app = app(&state);
    // Comparing long texts runs no Lua instruction, so the script reads the
    // cancellation only after some hundred comparisons.
    let busy = r#"
        local a, b = ("x"):rep(8e6) .. "a", ("x"):rep(8e6) .. "b"
        local n = 0
        graph.create_document("notes", { _key = "started" })
        while true do if a < b then n = n + 1 end end"#;
    let running = tokio::spawn(send(app.clone(), script(busy)));
    let backend = state.backend.clone();
    wait_until("the script starts", || {
        futures_util::future::FutureExt::now_or_never(backend.get_document("notes", "started"))
            .is_some_and(|read| read.unwrap().is_some())
    });
    // One that waits and is dropped never takes the slot.
    let queued = tokio::spawn(send(
        app.clone(),
        script(r#"graph.create_document("notes", { _key = "queued" })"#),
    ));
    std::thread::sleep(Duration::from_millis(100));
    queued.abort();
    assert!(queued.await.unwrap_err().is_cancelled());

    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    // The request is gone and its script still compares.
    assert_eq!(state.cgql_slots.free(), 0);
    wait_until("the dropped script stops", || state.cgql_slots.free() == 1);

    let (status, body) = send(app, script("return 1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        state
            .backend
            .get_document("notes", "queued")
            .await
            .unwrap()
            .is_none()
    );
}
