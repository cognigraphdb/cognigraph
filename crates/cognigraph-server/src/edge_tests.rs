//! What the request edge counts and logs: a 408 from the request timeout and
//! a 429 from the rate limiter are answers like any other; only the exact
//! probe paths skip the limiter; an error body larger than the logged part
//! reaches the client unchanged.

use std::net::SocketAddr;

use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use tower::ServiceExt;

use super::*;
use crate::hardening::{Metrics, RecentErrors};

const BIG: usize = 100 * 1024;

fn observability() -> Observability {
    Observability {
        metrics: Arc::new(Metrics::new()),
        errors: Arc::new(RecentErrors::new(32)),
    }
}

fn routes() -> Router {
    Router::new()
        .route("/fast", get(|| async { "fast" }))
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                "slow"
            }),
        )
        .route(
            "/big-error",
            get(|| async {
                let message = "x".repeat(BIG);
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    axum::Json(serde_json::json!({ "error": message })),
                )
            }),
        )
        .route(
            "/big-stream",
            get(|| async {
                // Ten 16 KiB chunks: the logged part ends partway through.
                let chunks = (0..10u8).map(|n| {
                    Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![b'a' + n; 16 * 1024]))
                });
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Body::from_stream(futures_util::stream::iter(chunks)),
                )
            }),
        )
        .route(
            "/broken-stream",
            get(|| async {
                let chunks = [
                    Ok(axum::body::Bytes::from_static(b"{\"error\": \"partial")),
                    Err(std::io::Error::other("the producer failed")),
                ];
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Body::from_stream(futures_util::stream::iter(chunks)),
                )
            }),
        )
        .fallback(|| async { "anything" })
}

fn app(observability: &Observability, per_window: Option<u32>) -> Router {
    let limiter = per_window.map(|max| Arc::new(RateLimiter::new(max, 60)));
    let peer: SocketAddr = "192.0.2.7:4000".parse().unwrap();
    edge(
        routes(),
        observability.clone(),
        Duration::from_millis(50),
        limiter,
        None,
    )
    .layer(MockConnectInfo(peer))
}

async fn call(app: &Router, path: &str) -> (StatusCode, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, body.to_vec())
}

fn line(observability: &Observability, start: &str) -> String {
    let text = observability.metrics.render();
    text.lines()
        .find(|line| line.starts_with(start))
        .unwrap_or_else(|| panic!("no {start} in\n{text}"))
        .to_string()
}

fn logged(observability: &Observability) -> Vec<(u16, String)> {
    observability
        .errors
        .snapshot(None, false)
        .into_iter()
        .map(|event| (event.status, event.path))
        .collect()
}

#[tokio::test]
async fn a_timed_out_request_is_counted_and_logged() {
    let observability = observability();
    let app = app(&observability, None);
    let (status, _) = call(&app, "/slow").await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT);
    assert_eq!(
        line(&observability, "cognigraph_responses_total{class=\"4xx\"}"),
        "cognigraph_responses_total{class=\"4xx\"} 1"
    );
    assert_eq!(
        line(&observability, "cognigraph_request_duration_seconds_count"),
        "cognigraph_request_duration_seconds_count 1"
    );
    assert_eq!(logged(&observability), vec![(408, "/slow".to_string())]);
}

#[tokio::test]
async fn a_rate_limited_request_is_counted_and_logged() {
    let observability = observability();
    let app = app(&observability, Some(1));
    assert_eq!(call(&app, "/fast").await.0, StatusCode::OK);
    let (status, body) = call(&app, "/fast").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let body = String::from_utf8(body).unwrap();
    assert!(body.contains("rate_limited"), "{body}");
    assert_eq!(
        line(&observability, "cognigraph_requests_total"),
        "cognigraph_requests_total 2"
    );
    assert_eq!(
        line(&observability, "cognigraph_responses_total{class=\"4xx\"}"),
        "cognigraph_responses_total{class=\"4xx\"} 1"
    );
    assert_eq!(logged(&observability), vec![(429, "/fast".to_string())]);
}

#[tokio::test]
async fn only_the_exact_probe_paths_skip_the_limiter() {
    let observability = observability();
    let app = app(&observability, Some(1));
    assert_eq!(call(&app, "/fast").await.0, StatusCode::OK);
    for probe in [
        "/health",
        "/health/database",
        "/health/jobs",
        "/health/promotions",
        "/metrics",
    ] {
        assert_ne!(
            call(&app, probe).await.0,
            StatusCode::TOO_MANY_REQUESTS,
            "{probe}"
        );
    }
    for lookalike in [
        "/healthz",
        "/health-console",
        "/health/other",
        "/metrics/x",
        "/api/health",
    ] {
        assert_eq!(
            call(&app, lookalike).await.0,
            StatusCode::TOO_MANY_REQUESTS,
            "{lookalike}"
        );
    }
}

#[tokio::test]
async fn an_error_body_larger_than_the_logged_part_reaches_the_client_whole() {
    let observability = observability();
    let app = app(&observability, None);
    let (status, body) = call(&app, "/big-error").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"].as_str().unwrap().len(), BIG);
    let events = observability.errors.snapshot(None, false);
    assert_eq!(events.len(), 1);
    let message = &events[0].message;
    assert!(!message.is_empty(), "the logged message keeps the start");
    assert!(message.len() < BIG, "the logged message is truncated");
}

#[tokio::test]
async fn a_streamed_error_body_reaches_the_client_whole_past_the_logged_part() {
    let observability = observability();
    let app = app(&observability, None);
    let (status, body) = call(&app, "/big-stream").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body.len(), 10 * 16 * 1024);
    for (n, chunk) in body.chunks(16 * 1024).enumerate() {
        assert!(
            chunk.iter().all(|byte| *byte == b'a' + n as u8),
            "chunk {n}"
        );
    }
    let events = observability.errors.snapshot(None, false);
    assert!(
        events[0].message.starts_with("aaaa"),
        "{}",
        events[0].message
    );
}

#[tokio::test]
async fn a_body_that_fails_partway_fails_for_the_client_too() {
    let observability = observability();
    let app = app(&observability, None);
    let response = app
        .clone()
        .oneshot(Request::get("/broken-stream").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        to_bytes(response.into_body(), usize::MAX).await.is_err(),
        "the client must not get a short body that looks complete"
    );
    assert_eq!(observability.errors.snapshot(None, false).len(), 1);
}
