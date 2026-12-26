//! A query or script that waited long for its turn is never told by a 408 that
//! its request timed out after its write was stored.
//!
//! The times are the server's defaults. What starts late has to end a twentieth
//! of the timeout before its request does. With a timeout of two seconds that
//! is a tenth of one, and a busy machine can pause for longer. No test waits 30
//! seconds either: the requests are already old when they are sent.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::{Extension, Router};
use cognigraph_auth::{Role, User};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};
use tower::ServiceExt;
use tower::util::MapFutureLayer;

use super::CgqlSlots;
use crate::hardening::{Metrics, Observability};
use crate::recent_errors::RecentErrors;
use crate::request_time::RequestTime;
use crate::state::AppState;
use crate::test_faults::FaultyBackend;

/// The default of the server. Nothing starts after 27 s, and what starts late
/// has to end at 28.5 s.
const TIMEOUT: Duration = Duration::from_secs(30);
/// The default too: nine tenths of it.
const BUDGET: u64 = 27_000;

/// How old a request is that then waits for `TURN`. It gets its turn a second
/// before nothing starts any more, and has at most 2.5 s left. If the wait did
/// not count, it would have 5 s and outlast its request by one.
const OLD: Duration = Duration::from_millis(23_500);
const TURN: Duration = Duration::from_millis(2_500);

const CGQL: &str = "/api/query";
const LUA: &str = "/api/lua/execute";

/// Takes minutes, before it writes `late/one`.
const LONG_WRITES: [(&str, &str); 2] = [
    (
        CGQL,
        "FOR a IN c LET x = (FOR b IN c \
         LET y = (FOR d IN c FILTER d.n == b.n + a.n RETURN 1) RETURN LENGTH(y)) \
         INSERT { _key: 'one', x: LENGTH(x) } INTO late",
    ),
    (
        LUA,
        "while true do end graph.create_document('late', {_key = 'one'})",
    ),
];

const SHORT_WRITES: [(&str, &str); 2] = [
    (CGQL, "INSERT { _key: \"one\" } INTO late RETURN NEW._key"),
    (LUA, "return graph.create_document('late', {_key = 'one'})"),
];

async fn state() -> AppState {
    state_with(|_| ()).await
}

/// With one slot.
async fn state_with(faults: impl FnOnce(&FaultyBackend)) -> AppState {
    let backend = NativeBackend::new();
    let kind = cognigraph_core::CollectionType::Document;
    backend.ensure_collection("c", kind).await.unwrap();
    let rows = (0..3_000).map(|n| json!({"_key": format!("k{n}"), "n": n}));
    backend.bulk_insert("c", rows.collect()).unwrap();
    let backend = FaultyBackend::new(backend);
    faults(&backend);
    let mut state = AppState::new(backend);
    state.lua_instruction_limit = None;
    state.cgql_budget = ExecutionBudget {
        time_budget_ms: Some(BUDGET),
        ..ExecutionBudget::unlimited()
    };
    state.cgql_slots = CgqlSlots::new(1, None);
    state
}

struct Answer {
    status: StatusCode,
    retry_after: Option<String>,
    body: Value,
    took: Duration,
}

/// Behind the edge, as an editor sends it, when the request is `old`.
async fn send(state: &AppState, old: Duration, what: (&str, &str)) -> Answer {
    send_slowly(state, old, what, Duration::ZERO).await
}

/// Its body arrives `late`.
async fn send_slowly(
    state: &AppState,
    old: Duration,
    (uri, text): (&str, &str),
    late: Duration,
) -> Answer {
    let started = Instant::now();
    let time = RequestTime::since(started - old, TIMEOUT);
    let observability = Observability {
        metrics: Arc::new(Metrics::new()),
        errors: Arc::new(RecentErrors::new(4)),
    };
    let routes = Router::new()
        .nest("/api/query", crate::routes::query::router())
        .nest("/api/lua", crate::routes::lua::router())
        .layer(Extension(User {
            key: "editor".into(),
            username: "editor".into(),
            role: Role::Editor,
            tenant: "default".into(),
        }))
        .layer(MapFutureLayer::new(move |request| time.scope(request)));
    // Answers 408 when the request is as old as its timeout.
    let app = crate::edge::edge(routes, observability, TIMEOUT - old, None, None);
    let field = if uri == LUA { "script" } else { "query" };
    let text = text.replace('\'', "\"");
    let body = json!({ field: text }).to_string();
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from_stream(futures_util::stream::once(async move {
            tokio::time::sleep(late).await;
            Ok::<_, std::convert::Infallible>(body)
        })))
        .unwrap();
    let response = app.with_state(state.clone()).oneshot(request).await;
    let response = response.unwrap();
    let status = response.status();
    let retry_after = response.headers().get(header::RETRY_AFTER);
    let retry_after = retry_after.map(|value| value.to_str().unwrap().to_string());
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    Answer {
        status,
        retry_after,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        took: started.elapsed(),
    }
}

/// Sends it `OLD` while something else has the slot for `TURN`.
async fn send_after_a_wait(state: &AppState, what: (&str, &str)) -> Answer {
    let slot = state.cgql_slots.take(state.cgql_budget).await.unwrap();
    let free = tokio::spawn(async move {
        tokio::time::sleep(TURN).await;
        drop(slot);
    });
    let answer = send(state, OLD, what).await;
    free.await.unwrap();
    answer
}

async fn stored(state: &AppState) -> usize {
    let late = state.backend.list_documents("late", None, None).await;
    late.map_or(0, |late| late.len())
}

/// It says that nothing was stored, and nothing is.
async fn assert_can_be_sent_again(state: &AppState, answer: &Answer, says: &str) {
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(answer.body["code"], "capacity_exceeded");
    assert_eq!(answer.retry_after.as_deref(), Some("1"));
    let error = answer.body["error"].as_str().unwrap();
    assert!(error.contains(says), "{error}");
    assert_nothing_is_stored(state).await;
}

/// Not by what still runs either.
async fn assert_nothing_is_stored(state: &AppState) {
    while state.cgql_slots.free() == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(stored(state).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_that_gets_no_turn_in_time_is_not_run() {
    let left = Duration::from_millis(500);
    for write in SHORT_WRITES {
        let state = state().await;
        let slot = state.cgql_slots.take(state.cgql_budget).await.unwrap();
        let answer = send(&state, TIMEOUT / 10 * 9 - left, write).await;
        assert!(answer.took >= left, "{:?}", answer.took);
        // The slot is free only now, and is not used any more.
        drop(slot);
        assert_can_be_sent_again(&state, &answer, "nothing was run").await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_that_waited_is_stored_and_answered() {
    for write in SHORT_WRITES {
        let state = state().await;
        let answer = send_after_a_wait(&state, write).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        assert_eq!(stored(&state).await, 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_that_has_too_little_time_left_ends_before_the_request() {
    for write in LONG_WRITES {
        let state = state().await;
        let answer = send_after_a_wait(&state, write).await;
        assert_can_be_sent_again(&state, &answer, "nothing was written").await;
    }
}

/// Then it cannot be sent again as if nothing had happened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_that_has_written_says_which_limit_ended_it() {
    let script = "graph.create_document('late', {_key = 'one'}) while true do end";
    let state = state().await;
    let answer = send_after_a_wait(&state, (LUA, script)).await;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer.body["code"], "lua_limit_exceeded");
    assert_eq!(stored(&state).await, 1);

    // Each row sorts 3,000 numbers four times when it is written.
    let sorts = ["LENGTH(SORTED(all))"; 4].join(" + ");
    let query = format!(
        "FOR a IN c LET all = (FOR b IN c RETURN b.n) INSERT {{ n: {sorts} + a.n }} INTO late"
    );
    let state = self::state().await;
    let answer = send_after_a_wait(&state, (CGQL, &query)).await;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer.body["budget"], "time");
    let limit = answer.body["limit"].as_u64().unwrap();
    assert!(limit <= 2_500, "{limit}");
    let stored = stored(&state).await;
    assert!(stored > 0 && stored < 3_000, "{stored}");
}

/// The search of an `UPSERT` can outlast the request. What it searched for is
/// not written any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_that_is_found_too_late_is_not_made() {
    // It may use 1.5 s, its request ends after 3, and it is found after 4.5.
    let left = Duration::from_secs(3);
    let mut writes = Vec::new();
    for query in [
        "UPSERT { n: -1 } INSERT { _key: 'one' } UPDATE { n: 0 } IN late",
        "UPSERT { _key: 'one' } INSERT { _key: 'one' } UPDATE { n: 0 } IN late",
    ] {
        let script = format!("return graph.query([[{query}]])");
        for (uri, text) in [(CGQL, query.to_string()), (LUA, script)] {
            let slow = |store: &FaultyBackend| store.slow_reads("late", left / 2 * 3);
            let state = state_with(slow).await;
            let kind = cognigraph_core::CollectionType::Document;
            state.backend.ensure_collection("late", kind).await.unwrap();
            writes.push((state, uri, text));
        }
    }
    let sent = writes.iter().map(|(state, uri, text)| async move {
        let answer = send(state, TIMEOUT - left, (uri, text)).await;
        assert_eq!(answer.status, StatusCode::REQUEST_TIMEOUT, "{text}");
        assert_nothing_is_stored(state).await;
    });
    futures_util::future::join_all(sent).await;
}

/// The wait for a thread counts like the one for a slot.
#[test]
fn a_write_whose_thread_comes_late_ends_before_the_request() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        for write in LONG_WRITES {
            let state = state().await;
            let busy = tokio::task::spawn_blocking(|| std::thread::sleep(TURN));
            let answer = send(&state, OLD, write).await;
            busy.await.unwrap();
            assert_can_be_sent_again(&state, &answer, "nothing was written").await;
        }
    });
}

/// The server is not blamed for what the client has used up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_that_arrived_slowly_is_told_so() {
    for write in SHORT_WRITES {
        let state = state().await;
        let answer = send_slowly(&state, OLD, write, TURN).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        assert_eq!(stored(&state).await, 1);

        let state = self::state().await;
        // It is there at 28.7 s, when nothing is left of its time.
        let old = Duration::from_millis(26_200);
        let answer = send_slowly(&state, old, write, TURN).await;
        assert_can_be_sent_again(&state, &answer, "nothing was written").await;
        let error = answer.body["error"].as_str().unwrap();
        let (_, late) = error.split_once("it started late: ").expect(error);
        let used: f64 = late.split_once(" s").unwrap().0.parse().unwrap();
        assert!((28.7..=30.0).contains(&used), "{error}");
        assert!(!error.contains("busy"), "{error}");
    }
}

/// Without a wait a long one is at fault itself, and would be again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_that_did_not_wait_has_its_whole_budget() {
    let codes = ["query_budget_exceeded", "lua_limit_exceeded"];
    for (write, code) in LONG_WRITES.into_iter().zip(codes) {
        let mut state = state().await;
        state.cgql_budget.time_budget_ms = Some(1_000);
        let answer = send(&state, Duration::ZERO, write).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(answer.body["code"], code);
        assert!(answer.took >= Duration::from_secs(1), "{:?}", answer.took);
        assert_eq!(stored(&state).await, 0);
    }
}

/// Only the time is a matter of the wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_other_error_is_still_told_after_a_wait() {
    let mut state = state().await;
    state.cgql_budget.max_memory_bytes = Some(8 << 20);
    let (bad, limit) = (StatusCode::BAD_REQUEST, StatusCode::UNPROCESSABLE_ENTITY);
    for (what, status, code) in [
        ((CGQL, "RETURN"), bad, "validation_error"),
        ((CGQL, "RETURN 1 + 'x'"), bad, "validation_error"),
        (
            (CGQL, "FOR a IN c FOR b IN c RETURN b"),
            limit,
            "query_budget_exceeded",
        ),
        ((LUA, "return ('x'):rep(2^30)"), limit, "lua_limit_exceeded"),
    ] {
        let answer = send_after_a_wait(&state, what).await;
        assert_eq!(answer.status, status, "{what:?}: {}", answer.body);
        assert_eq!(answer.body["code"], code, "{what:?}");
        assert_eq!(answer.retry_after, None);
    }
}
