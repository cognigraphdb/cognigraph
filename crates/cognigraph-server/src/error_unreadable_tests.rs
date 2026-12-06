//! A stored record that exists but cannot be read is a 503: the server
//! cannot answer correctly until the record is repaired, and it must not
//! answer as if the record were absent.

use axum::body::to_bytes;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use cognigraph_core::CogniGraphError;

use super::AppError;

#[tokio::test]
async fn an_unreadable_record_is_503_naming_it() {
    let response = AppError(CogniGraphError::UnreadableRecord(
        "tenant record `default` in the control store: unknown variant `paused`".into(),
    ))
    .into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let message = json["error"].as_str().unwrap();
    assert!(
        message.contains("`default`") && message.contains("cannot be read"),
        "{message}"
    );
}
