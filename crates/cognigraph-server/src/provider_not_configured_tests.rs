//! A server started without an embedding provider answers the routes that
//! need one with 503, a fixed message naming the setting and the code
//! `provider_not_configured`, never 500: it is the server's configuration,
//! not a failure, and a client can tell the two apart.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_core::CogniGraphError;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::error::AppError;
use crate::state::AppState;

const MESSAGE: &str = "No embedding provider is configured; set COGNIGRAPH_EMBEDDING_PROVIDER";

fn app() -> Router {
    Router::new()
        .nest("/api/search", crate::routes::search::router())
        .nest("/api/documents", crate::routes::documents::router())
        .with_state(AppState::new(NativeBackend::new()))
}

async fn post(path: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn assert_not_configured(path: &str, status: StatusCode, body: &Value) {
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {body}");
    assert_eq!(
        body,
        &json!({"error": MESSAGE, "code": "provider_not_configured"}),
        "{path}"
    );
}

#[tokio::test]
async fn each_search_route_answers_503_with_the_code() {
    for path in [
        "/api/search/semantic",
        "/api/search/hybrid",
        "/api/search/graph-augmented",
    ] {
        let (status, body) = post(path, json!({"query": "needle"})).await;
        assert_not_configured(path, status, &body);
    }
}

#[tokio::test]
async fn the_embed_route_answers_503_with_the_code() {
    let path = "/api/documents/embed";
    let (status, body) = post(
        path,
        json!({"collection": "docs", "items": [{"_key": "a", "text": "alpha"}]}),
    )
    .await;
    assert_not_configured(path, status, &body);
}

#[tokio::test]
async fn a_request_the_route_refuses_anyway_keeps_its_answer() {
    // Parameters are checked before the provider is looked for, and a
    // managed collection is refused before any provider work.
    let (status, _) = post("/api/search/hybrid", json!({"query": "needle", "rrf_k": 0})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post(
        "/api/documents/embed",
        json!({"collection": "_users", "items": [{"_key": "a", "text": "alpha"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_error_is_503_wherever_it_is_wrapped() {
    let error = CogniGraphError::InOperation {
        operation: "graph.search".into(),
        source: Box::new(super::embedding_not_configured()),
    };
    let response = axum::response::IntoResponse::into_response(AppError(error));
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["code"], "provider_not_configured");
    assert_eq!(super::embedding_not_configured().to_string(), MESSAGE);
}
