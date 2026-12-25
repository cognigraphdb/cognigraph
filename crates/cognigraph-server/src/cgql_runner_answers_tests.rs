//! Finished answers that nobody has taken yet keep new queries and scripts
//! waiting once they hold as much as all slots together may.

use std::time::Duration;

use axum::Extension;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use cognigraph_auth::{Role, User};
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::CgqlSlots;
use crate::state::AppState;

const MIB: usize = 1 << 20;
/// Enough for a query that returns a text of 1 MiB, which it counts twice.
const BUDGET: u64 = 3 << 20;
/// Answers of a little over 1 MiB until nothing starts, with two slots.
const FULL: usize = 6;
/// Longer than any of these requests takes when it need not wait.
const WAITS: Duration = Duration::from_millis(400);
/// No wait that ends takes this long.
const ENDS: Duration = Duration::from_secs(10);

/// With two slots.
async fn state(memory: Option<u64>) -> AppState {
    let mut state = AppState::new(NativeBackend::new());
    state.cgql_budget = ExecutionBudget {
        max_memory_bytes: memory,
        ..ExecutionBudget::unlimited()
    };
    state.cgql_slots = CgqlSlots::new(2, memory);
    let text = "x".repeat(MIB);
    state
        .backend
        .create_document("texts", json!({"_key": "t", "body": text}))
        .await
        .unwrap();
    state
}

async fn post(state: &AppState, uri: &str, body: Value) -> Response {
    let app = Router::new()
        .nest("/api/query", crate::routes::query::router())
        .nest("/api/search", crate::routes::search::router())
        .nest("/api/lua", crate::routes::lua::router())
        .layer(Extension(User {
            key: "editor".into(),
            username: "editor".into(),
            role: Role::Editor,
            tenant: "default".into(),
        }))
        .with_state(state.clone());
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    app.oneshot(request).await.unwrap()
}

/// The routes that make such answers, each with one of a little over 1 MiB and
/// a small one.
const ROUTES: [(&str, &str, &str, &str); 3] = [
    (
        "/api/query",
        "query",
        "FOR t IN texts RETURN t.body",
        "RETURN 1",
    ),
    (
        "/api/search/query",
        "query",
        "FOR t IN texts RETURN t.body",
        "RETURN 1",
    ),
    (
        "/api/lua/execute",
        "script",
        "return ('x'):rep(2^20)",
        "return 1",
    ),
];

async fn large(state: &AppState, (uri, field, text, _): (&str, &str, &str, &str)) -> Response {
    let answer = post(state, uri, json!({ field: text }));
    let response = tokio::time::timeout(ENDS, answer).await.expect(uri);
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    response
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_one_waits_until_enough_was_sent() {
    for route in ROUTES {
        let (uri, field, _, small) = route;
        let state = state(Some(BUDGET)).await;
        let mut kept = Vec::new();
        for _ in 0..FULL {
            kept.push(large(&state, route).await);
        }
        let mut next = Box::pin(post(&state, uri, json!({ field: small })));
        let early = tokio::time::timeout(WAITS, &mut next).await;
        assert!(early.is_err(), "{uri} did not wait");

        // Two pieces of one answer are enough: they are a little over the limit.
        let mut body = kept.pop().unwrap().into_body().into_data_stream();
        let mut read = 0;
        for _ in 0..2 {
            read += body.next().await.unwrap().unwrap().len();
        }
        let response = tokio::time::timeout(ENDS, next).await.expect(uri);
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert_eq!(state.cgql_slots.free(), 2, "{uri}");
        // The one that was begun is still whole.
        while let Some(piece) = body.next().await {
            read += piece.unwrap().len();
        }
        assert!(read > MIB && read < MIB + 100, "{uri}: {read}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_whose_client_left_makes_room() {
    let state = state(Some(BUDGET)).await;
    let mut kept = Vec::new();
    for _ in 0..FULL {
        kept.push(large(&state, ROUTES[0]).await);
    }
    // More than there are slots, and all of them go on.
    let mut waiting = tokio::task::JoinSet::new();
    for _ in 0..5 {
        let state = state.clone();
        waiting
            .spawn(async move { post(&state, "/api/query", json!({"query": "RETURN 1"})).await });
    }
    let early = tokio::time::timeout(WAITS, waiting.join_next()).await;
    assert!(early.is_err(), "one did not wait");
    kept.pop();
    let all = tokio::time::timeout(ENDS, waiting.join_all()).await;
    for response in all.expect("all of them go on") {
        assert_eq!(response.status(), StatusCode::OK);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_is_dropped_while_it_waits_gives_its_slot_back() {
    let state = state(Some(BUDGET)).await;
    let mut kept = Vec::new();
    for _ in 0..FULL {
        kept.push(large(&state, ROUTES[0]).await);
    }
    let next = post(&state, "/api/query", json!({"query": "RETURN 1"}));
    assert!(tokio::time::timeout(WAITS, next).await.is_err());
    assert_eq!(state.cgql_slots.free(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_memory_budget_nothing_waits() {
    let state = state(None).await;
    let mut kept = Vec::new();
    for _ in 0..FULL * 2 {
        kept.push(large(&state, ROUTES[0]).await);
    }
}

#[test]
fn the_limit_is_what_all_slots_may_hold() {
    assert_eq!(CgqlSlots::new(4, Some(256)).most_unsent(), Some(1024));
    assert_eq!(CgqlSlots::new(4, None).most_unsent(), None);
    // More than can be counted is no limit.
    assert_eq!(CgqlSlots::new(4, Some(u64::MAX)).most_unsent(), None);
}
