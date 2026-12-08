use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use cognigraph_core::{CogniGraphError, ScriptErrorKind};

/// Wrapper to convert CogniGraphError into Axum HTTP responses.
#[derive(Debug)]
pub struct AppError(pub CogniGraphError);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        // An error wrapped in an operation answers as the error it wraps,
        // under the wrapper's text.
        let cause = self.0.innermost();
        let retry_after = matches!(cause, CogniGraphError::CapacityExceeded(_));
        let (status, message) = match cause {
            CogniGraphError::DocumentNotFound { .. } => (StatusCode::NOT_FOUND, self.0.to_string()),
            CogniGraphError::CollectionNotFound(_) => (StatusCode::NOT_FOUND, self.0.to_string()),
            CogniGraphError::DocumentConflict(_) => (StatusCode::CONFLICT, self.0.to_string()),
            CogniGraphError::UniqueViolation { .. } => (StatusCode::CONFLICT, self.0.to_string()),
            CogniGraphError::CapacityExceeded(_) => {
                (StatusCode::TOO_MANY_REQUESTS, self.0.to_string())
            }
            CogniGraphError::AuthError(_) => (StatusCode::UNAUTHORIZED, self.0.to_string()),
            CogniGraphError::TenantRequired => (StatusCode::UNAUTHORIZED, self.0.to_string()),
            CogniGraphError::Forbidden(_) => (StatusCode::FORBIDDEN, self.0.to_string()),
            CogniGraphError::EnterpriseFeatureRequired(_) => {
                (StatusCode::FORBIDDEN, self.0.to_string())
            }
            CogniGraphError::ValidationError(_) => (StatusCode::BAD_REQUEST, self.0.to_string()),
            // Not 408 or 429: clients and proxies retry those, and a budget
            // refusal is deterministic.
            CogniGraphError::QueryBudgetExceeded { .. } => {
                (StatusCode::UNPROCESSABLE_ENTITY, self.0.to_string())
            }
            CogniGraphError::ConnectionError(_) => {
                (StatusCode::SERVICE_UNAVAILABLE, self.0.to_string())
            }
            // The answer depends on a record this server cannot read until
            // it is repaired; answering as if it were absent could admit or
            // hide what it describes.
            CogniGraphError::UnreadableRecord(_) => {
                (StatusCode::SERVICE_UNAVAILABLE, self.0.to_string())
            }
            // The upstream failed, not this server; the text is fixed and
            // the detail was logged where the failure was caught.
            CogniGraphError::ProviderUnavailable { .. } => {
                (StatusCode::BAD_GATEWAY, self.0.to_string())
            }
            // This server runs without the provider; retrying will not help
            // until it is configured, which the code and text say.
            CogniGraphError::ProviderNotConfigured { .. } => {
                (StatusCode::SERVICE_UNAVAILABLE, self.0.to_string())
            }
            // The caller's script is at fault, not this server.
            CogniGraphError::ScriptError {
                kind: ScriptErrorKind::Syntax,
                ..
            } => (StatusCode::BAD_REQUEST, self.0.to_string()),
            CogniGraphError::ScriptError { .. } => {
                (StatusCode::UNPROCESSABLE_ENTITY, self.0.to_string())
            }
            _ => (StatusCode::INTERNAL_SERVER_ERROR, self.0.to_string()),
        };

        let mut body = serde_json::json!({ "error": message });
        if let CogniGraphError::ScriptError { kind, .. } = cause {
            body["code"] = serde_json::json!(match kind {
                ScriptErrorKind::Syntax => "lua_syntax_error",
                ScriptErrorKind::Runtime => "lua_script_error",
                ScriptErrorKind::Limit => "lua_limit_exceeded",
            });
        }
        if matches!(cause, CogniGraphError::EnterpriseFeatureRequired(_)) {
            body["code"] = serde_json::json!("enterprise_feature_required");
        }
        if matches!(cause, CogniGraphError::UniqueViolation { .. }) {
            body["code"] = serde_json::json!("unique_violation");
        }
        if matches!(cause, CogniGraphError::ProviderUnavailable { .. }) {
            body["code"] = serde_json::json!("provider_unavailable");
        }
        if matches!(cause, CogniGraphError::TenantRequired) {
            body["code"] = serde_json::json!("tenant_required");
        }
        if matches!(cause, CogniGraphError::ProviderNotConfigured { .. }) {
            body["code"] = serde_json::json!("provider_not_configured");
        }
        if let CogniGraphError::QueryBudgetExceeded {
            budget,
            limit,
            unit,
            ..
        } = cause
        {
            body["code"] = serde_json::json!("query_budget_exceeded");
            body["budget"] = serde_json::json!(budget);
            body["limit"] = serde_json::json!(limit);
            body["unit"] = serde_json::json!(unit);
        }
        let mut response = (status, axum::Json(body)).into_response();
        if retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        }
        response
    }
}

impl From<CogniGraphError> for AppError {
    fn from(err: CogniGraphError) -> Self {
        AppError(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    /// Helper: convert an AppError into a (StatusCode, serde_json::Value) pair.
    async fn response_parts(err: AppError) -> (StatusCode, serde_json::Value) {
        let response = err.into_response();
        let status = response.status();
        let body_bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        (status, json)
    }

    #[tokio::test]
    async fn document_not_found_returns_404() {
        let err = AppError(CogniGraphError::DocumentNotFound {
            collection: "docs".into(),
            key: "42".into(),
        });
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(json.get("error").is_some());
        assert!(json["error"].as_str().unwrap().contains("docs/42"));
    }

    #[tokio::test]
    async fn collection_not_found_returns_404() {
        let err = AppError(CogniGraphError::CollectionNotFound("users".into()));
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(json["error"].as_str().unwrap().contains("users"));
    }

    #[tokio::test]
    async fn auth_error_returns_401() {
        let err = AppError(CogniGraphError::AuthError("bad token".into()));
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(json["error"].as_str().unwrap().contains("bad token"));
    }

    #[tokio::test]
    async fn validation_error_returns_400() {
        let err = AppError(CogniGraphError::ValidationError("missing field".into()));
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(json["error"].as_str().unwrap().contains("missing field"));
    }

    #[tokio::test]
    async fn connection_error_returns_503() {
        let err = AppError(CogniGraphError::ConnectionError("timeout".into()));
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(json["error"].as_str().unwrap().contains("timeout"));
    }

    #[tokio::test]
    async fn backend_error_returns_500() {
        let err = AppError(CogniGraphError::BackendError("disk full".into()));
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(json["error"].as_str().unwrap().contains("disk full"));
    }

    #[tokio::test]
    async fn query_error_returns_500() {
        let err = AppError(CogniGraphError::QueryError("syntax error".into()));
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(json["error"].as_str().unwrap().contains("syntax error"));
    }

    #[tokio::test]
    async fn embedding_error_returns_500() {
        let err = AppError(CogniGraphError::EmbeddingError("dim mismatch".into()));
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(json["error"].as_str().unwrap().contains("dim mismatch"));
    }

    #[tokio::test]
    async fn serialization_error_returns_500() {
        let serde_err = serde_json::from_str::<serde_json::Value>("not json").unwrap_err();
        let err = AppError(CogniGraphError::SerializationError(serde_err));
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(json.get("error").is_some());
    }

    #[tokio::test]
    async fn lua_error_returns_500() {
        let err = AppError(CogniGraphError::LuaError("runtime fault".into()));
        let (status, json) = response_parts(err).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(json["error"].as_str().unwrap().contains("runtime fault"));
    }

    #[test]
    fn from_cognigraph_error() {
        let core_err = CogniGraphError::BackendError("test".into());
        let app_err: AppError = core_err.into();
        assert!(matches!(app_err.0, CogniGraphError::BackendError(_)));
    }

    #[tokio::test]
    async fn document_conflict_maps_to_409() {
        let err = AppError(CogniGraphError::DocumentConflict("docs/a".into()));
        let (status, body) = response_parts(err).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "Document conflict: docs/a");
    }

    #[tokio::test]
    async fn capacity_exceeded_maps_to_429_with_retry_after() {
        let response = AppError(CogniGraphError::CapacityExceeded(
            "durable job queue is full".into(),
        ))
        .into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers().get(header::RETRY_AFTER).unwrap(), "1");
        let body_bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(
            body["error"],
            "Capacity exceeded: durable job queue is full"
        );
    }
}

#[cfg(test)]
#[path = "error_unique_tests.rs"]
mod unique_tests;

#[cfg(test)]
#[path = "error_unreadable_tests.rs"]
mod unreadable_tests;
