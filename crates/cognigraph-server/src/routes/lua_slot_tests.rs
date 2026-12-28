//! Scripts take their slots from the number CGQL queries run under: beyond it
//! they wait, and a slot is free when its script has really stopped.
//!
//! The runtime has two workers, and every wait is a sleep of the test thread:
//! a runtime timer cannot fire while a script holds a worker, which is the
//! failure these tests are for.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_auth::Role;
use cognigraph_embeddings::EmbeddingProvider;
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::cgql_runner::CgqlSlots;

/// Runs until something stops it.
const ENDLESS: &str = "while true do end";

/// Holds a script in `graph.embed` until the test lets it go. It blocks the
/// thread, so that dropping the request cannot end the call.
struct Holding {
    entered: Sender<()>,
    release: Mutex<Receiver<()>>,
}

#[async_trait::async_trait]
impl EmbeddingProvider for Holding {
    async fn embed(&self, _: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        self.entered.send(())?;
        self.release.lock().unwrap().recv()?;
        Ok(vec![vec![1.0]])
    }
    fn dimension(&self) -> Option<usize> {
        Some(1)
    }
    fn model_name(&self) -> &str {
        "holding"
    }
}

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
async fn health_answers_while_scripts_run_and_wait() {
    let state = state(20_000, 2).await;
    let app = app(&state);
    let scripts: Vec<_> = (0..8)
        .map(|_| tokio::spawn(send(app.clone(), script(ENDLESS))))
        .collect();
    wait_until("the scripts start", || state.cgql_slots.free() == 0);
    // If they held the workers, the answer would come after their 20 s.
    let health = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let (status, _) = tokio::spawn(send(app, health)).await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(scripts.iter().all(|script| !script.is_finished()));

    for script in scripts {
        script.abort();
    }
    wait_until("the scripts stop", || state.cgql_slots.free() == 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eight_scripts_run_two_at_a_time() {
    const BUDGET: Duration = Duration::from_millis(400);
    let state = state(BUDGET.as_millis() as u64, 2).await;
    let app = app(&state);
    let started = Instant::now();
    let scripts: Vec<_> = (0..8)
        .map(|_| tokio::spawn(send(app.clone(), script(ENDLESS))))
        .collect();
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
    let took = started.elapsed();
    assert!(took >= BUDGET * 4, "{took:?}");
    assert_eq!(state.cgql_slots.free(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_runs_its_queries_in_its_own_slot_and_shares_the_number_with_queries() {
    let state = state(120_000, 1).await;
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
    running.abort();
    let (status, body) = query.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"], json!([1]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_request_keeps_its_slot_until_the_script_has_stopped() {
    let (entered, has_entered) = channel();
    let (release, released) = channel();
    let state = state(120_000, 1).await.with_embedder(Holding {
        entered,
        release: Mutex::new(released),
    });
    let app = app(&state);
    let held = r#"graph.embed("x") while true do end"#;
    let running = tokio::spawn(send(app.clone(), script(held)));
    has_entered.recv_timeout(Duration::from_secs(30)).unwrap();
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
    // The request is gone and its script is not, however long that takes.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(state.cgql_slots.free(), 0);
    release.send(()).unwrap();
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
