//! A handler panic answers 500 to that request only, is counted and appears
//! in the recent-errors log; a poisoned lock is taken with its data.

use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Request as HttpRequest, StatusCode};
use axum::routing::get;
use tower::ServiceExt;

use super::*;
use crate::hardening::RecentErrors;

fn router() -> (Router, Observability) {
    let observability = Observability {
        metrics: Arc::new(Metrics::new()),
        errors: Arc::new(RecentErrors::new(16)),
    };
    let app = Router::new()
        .route("/fine", get(|| async { "fine" }))
        .route(
            "/panic-str",
            get(|| async {
                if true {
                    panic!("a static message");
                }
                "unreachable"
            }),
        )
        .route(
            "/panic-later",
            get(|| async {
                // The panic comes on a later poll, after the handler waited.
                tokio::task::yield_now().await;
                if true {
                    panic!("{} built at run time", "a message");
                }
                "unreachable"
            }),
        );
    let metrics = observability.metrics.clone();
    (
        record(catch(app, metrics), observability.clone()),
        observability,
    )
}

async fn call(app: &Router, path: &str) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(HttpRequest::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

fn metric(observability: &Observability, line_start: &str) -> String {
    let text = observability.metrics.render();
    text.lines()
        .find(|line| line.starts_with(line_start))
        .unwrap_or_else(|| panic!("no {line_start} in\n{text}"))
        .to_string()
}

#[tokio::test]
async fn a_panicking_handler_answers_500_and_is_counted_and_logged() {
    let (app, observability) = router();
    for path in ["/panic-str", "/panic-later"] {
        let (status, body) = call(&app, path).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["error"], PANIC_MESSAGE, "{path}");
        assert_eq!(body["code"], "internal_error", "{path}");
    }
    assert_eq!(
        metric(&observability, "cognigraph_handler_panics_total"),
        "cognigraph_handler_panics_total 2"
    );
    assert_eq!(
        metric(&observability, "cognigraph_responses_total{class=\"5xx\"}"),
        "cognigraph_responses_total{class=\"5xx\"} 2"
    );
    let events = observability.errors.snapshot(None, false);
    let logged: Vec<(&str, u16, &str)> = events
        .iter()
        .map(|event| (event.path.as_str(), event.status, event.message.as_str()))
        .collect();
    assert_eq!(
        logged,
        [
            ("/panic-later", 500, PANIC_MESSAGE),
            ("/panic-str", 500, PANIC_MESSAGE)
        ]
    );
}

#[tokio::test]
async fn the_panic_does_not_reach_other_requests() {
    let (app, observability) = router();
    let (before, _) = call(&app, "/fine").await;
    let (panicked, _) = call(&app, "/panic-str").await;
    let (after, body) = call(&app, "/fine").await;
    assert_eq!(
        (before, panicked, after),
        (
            StatusCode::OK,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::OK
        )
    );
    assert_eq!(body, "fine");
    assert_eq!(
        metric(&observability, "cognigraph_responses_total{class=\"2xx\"}"),
        "cognigraph_responses_total{class=\"2xx\"} 2"
    );
}

#[test]
fn a_poisoned_lock_is_taken_with_its_data() {
    let lock = Arc::new(Mutex::new(vec![1]));
    let held = lock.clone();
    let _ = std::thread::spawn(move || {
        let mut guard = held.lock().unwrap();
        guard.push(2);
        panic!("poison the lock");
    })
    .join();
    assert!(lock.is_poisoned());
    assert_eq!(*lock.lock().recover(), [1, 2]);
}
