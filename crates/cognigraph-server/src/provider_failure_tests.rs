//! A failing embedding or completion provider reaches the client as 502 with
//! a fixed message: none of the upstream status text or body is in the
//! response. The routes run against the real OpenAI provider pointed at a
//! local stub that answers 401 with a JSON error, or 500 with a large HTML
//! page.

use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_core::CogniGraphError;
use cognigraph_embeddings::RetryPolicy;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tower::ServiceExt;

use super::embedding_failure;
use crate::error::AppError;
use crate::state::AppState;

const MARKER: &str = "UPSTREAM-SECRET-7f3a";

/// A local HTTP server that answers every request with `status` and `body`.
async fn upstream(status: u16, body: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let mut length = 0;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut request = vec![0; length];
                let _ = reader.read_exact(&mut request).await;
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let stream = reader.get_mut();
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(body.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    base
}

fn unauthorized() -> (u16, String) {
    (
        401,
        json!({"error": {"message": format!("{MARKER} key sk-live-abc is over quota")}})
            .to_string(),
    )
}

fn large_page() -> (u16, String) {
    let page = format!(
        "<html><body>{MARKER} proxy internal-gw.example.test {}</body></html>",
        "x".repeat(200_000)
    );
    (500, page)
}

async fn app((status, body): (u16, String)) -> Router {
    let base = upstream(status, body).await;
    let provider = cognigraph_embeddings::openai::OpenAiProvider::new(
        "synthetic-test-key".into(),
        Some(base),
        None,
    )
    .unwrap()
    .with_retry(RetryPolicy {
        attempts: 1,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(1),
        max_retry_after: Duration::from_millis(1),
    });
    let state = AppState::new(NativeBackend::new()).with_embedder(provider);
    Router::new()
        .nest("/api/search", crate::routes::search::router())
        .nest("/api/documents", crate::routes::documents::router())
        .with_state(state)
}

async fn post(app: Router, path: &str, body: Value) -> (StatusCode, String) {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

fn assert_fixed(status: StatusCode, body: &str, provider: &str) {
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(!body.contains(MARKER), "{body}");
    assert!(!body.contains("401") && !body.contains("500"), "{body}");
    assert!(
        !body.contains("example.test") && !body.contains("sk-live"),
        "{body}"
    );
    let value: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        value,
        json!({
            "error": format!("The {provider} provider failed; the server log has the details"),
            "code": "provider_unavailable",
        })
    );
}

const SEARCHES: [&str; 3] = [
    "/api/search/semantic",
    "/api/search/hybrid",
    "/api/search/graph-augmented",
];

#[tokio::test]
async fn search_routes_answer_502_without_the_upstream_401_text() {
    for path in SEARCHES {
        let (status, body) =
            post(app(unauthorized()).await, path, json!({"query": "needle"})).await;
        assert_fixed(status, &body, "embedding");
    }
}

#[tokio::test]
async fn search_routes_answer_502_without_a_large_upstream_page() {
    for path in SEARCHES {
        let (status, body) = post(app(large_page()).await, path, json!({"query": "needle"})).await;
        assert_fixed(status, &body, "embedding");
    }
}

#[tokio::test]
async fn the_embed_route_answers_502_without_the_upstream_text() {
    for reply in [unauthorized(), large_page()] {
        let (status, body) = post(
            app(reply).await,
            "/api/documents/embed",
            json!({"collection": "docs", "items": [{"_key": "a", "text": "alpha"}]}),
        )
        .await;
        assert_fixed(status, &body, "embedding");
    }
}

/// Answers with no vectors at all, whatever it is asked.
struct NoVectors;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for NoVectors {
    async fn embed(&self, _: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn a_provider_that_returns_no_vectors_is_the_fixed_502() {
    let app = || {
        Router::new()
            .nest("/api/search", crate::routes::search::router())
            .nest("/api/documents", crate::routes::documents::router())
            .with_state(AppState::new(NativeBackend::new()).with_embedder(NoVectors))
    };
    for path in SEARCHES {
        let (status, body) = post(app(), path, json!({"query": "needle"})).await;
        assert_fixed(status, &body, "embedding");
    }
    let (status, body) = post(
        app(),
        "/api/documents/embed",
        json!({"collection": "docs", "items": [{"_key": "a", "text": "alpha"}]}),
    )
    .await;
    assert_fixed(status, &body, "embedding");
}

#[tokio::test]
async fn embedding_failure_is_the_fixed_502() {
    let error = embedding_failure("query embedding", &anyhow::anyhow!("{MARKER}"));
    assert!(matches!(
        error,
        CogniGraphError::ProviderUnavailable {
            provider: "embedding"
        }
    ));
    assert!(!error.to_string().contains(MARKER));
}

#[cfg(feature = "enterprise")]
#[test]
fn a_provider_failure_in_a_construct_step_is_the_fixed_error() {
    use super::completion_step_failure;
    let upstream = cognigraph_embeddings::ProviderError::wrap(anyhow::anyhow!(
        "OpenAI completion error (401): {MARKER}"
    ));
    let error = completion_step_failure("judge", &upstream.context("judging neuron x"));
    assert!(matches!(
        error,
        CogniGraphError::ProviderUnavailable {
            provider: "completion"
        }
    ));
    assert_eq!(
        error.to_string(),
        "The completion provider failed; the server log has the details"
    );
}

#[cfg(feature = "enterprise")]
#[test]
fn any_other_construct_error_keeps_its_text() {
    use super::completion_step_failure;
    let error = completion_step_failure("drafting", &anyhow::anyhow!("chunk list is empty"));
    assert!(
        matches!(&error, CogniGraphError::BackendError(text) if text == "drafting: chunk list is empty")
    );
}

#[tokio::test]
async fn the_response_carries_a_code_and_no_detail() {
    let response = axum::response::IntoResponse::into_response(AppError(
        CogniGraphError::ProviderUnavailable {
            provider: "completion",
        },
    ));
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["code"], "provider_unavailable");
}
