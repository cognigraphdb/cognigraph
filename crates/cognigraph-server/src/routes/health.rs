use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    let router = Router::new()
        .route("/", get(health_check))
        .route("/database", get(database_check));
    #[cfg(feature = "enterprise")]
    let router = router
        .route("/jobs", get(jobs_check))
        .route("/promotions", get(promotions_check));
    router
}

#[cfg(feature = "enterprise")]
async fn promotions_check(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    match state.promotions.health() {
        Ok(()) => (
            StatusCode::OK,
            Json(crate::promotions::promotion_status_value(true, None)),
        ),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(crate::promotions::promotion_status_value(
                false,
                Some("promotion repository unavailable"),
            )),
        ),
    }
}

#[cfg(feature = "enterprise")]
async fn jobs_check(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    jobs_response(state.jobs.health())
}

#[cfg(feature = "enterprise")]
fn jobs_response(health: Result<(), String>) -> (StatusCode, Json<serde_json::Value>) {
    match health {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "jobs": "ready",
            })),
        ),
        // The detail names tenants and storage errors: it goes to the
        // server log, never to the unauthenticated caller.
        Err(error) => {
            tracing::warn!(%error, "jobs readiness probe failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "status": "error",
                    "jobs": "unavailable",
                })),
            )
        }
    }
}

async fn health_check() -> Json<serde_json::Value> {
    alive("ok")
}

/// The answer of a server that runs, whether or not it is ready.
pub(crate) fn alive(status: &str) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": status,
        "service": "cognigraph",
        "version": env!("CARGO_PKG_VERSION"),
        "edition": if cfg!(feature = "enterprise") { "enterprise" } else { "community" },
    }))
}

/// Readiness. In multi-tenant mode it checks the control store (with
/// authentication) or the data directory (without), never a tenant store:
/// probing through the routed backend would open, or create, the default
/// tenant's store and report only on it.
async fn database_check(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    #[cfg(feature = "enterprise")]
    if let Some(registry) = &state.tenant_registry {
        let result = match (&state.auth, registry.data_dir()) {
            (Some(auth), _) => auth.ping().await,
            (None, Some(dir)) if dir.is_dir() => Ok(()),
            (None, Some(dir)) => Err(cognigraph_core::CogniGraphError::ConnectionError(format!(
                "data directory {} is not a directory",
                dir.display()
            ))),
            (None, None) => Ok(()),
        };
        return database_response(result);
    }
    database_response(state.backend.ping().await)
}

fn database_response(result: cognigraph_core::Result<()>) -> (StatusCode, Json<serde_json::Value>) {
    match result {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "database": "connected",
            })),
        ),
        // The error may name a path or a tenant: logged, not answered.
        Err(error) => {
            tracing::warn!(%error, "database readiness probe failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "status": "error",
                    "database": "disconnected",
                })),
            )
        }
    }
}

#[cfg(test)]
#[path = "health_disclosure_tests.rs"]
mod disclosure_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use cognigraph_core::CogniGraphError;

    #[test]
    fn database_ping_failure_is_not_ready() {
        let (status, Json(body)) = database_response(Err(CogniGraphError::ConnectionError(
            "database unavailable".into(),
        )));

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "error");
        assert_eq!(body["database"], "disconnected");
    }

    #[test]
    fn database_ping_success_is_ready() {
        let (status, Json(body)) = database_response(Ok(()));

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "ok");
        assert_eq!(body["database"], "connected");
    }
}
