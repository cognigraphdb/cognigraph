//! A tenant lifecycle refusal answers with the status of what is wrong with
//! the request or the tenant. 401 means the caller's credentials failed, and
//! the console signs out on it, so a bad name, an unknown tenant or the
//! default tenant's deletion must never answer 401.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cognigraph_auth::{AuthProvider, DEFAULT_TENANT};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::state::AppState;
use crate::tenancy::TenantRegistry;

async fn state(auth: bool) -> AppState {
    let backend = Arc::new(NativeBackend::new());
    let mut state = AppState::new_shared(backend.clone());
    if auth {
        let provider = AuthProvider::new(backend).await.unwrap();
        provider.create_tenant(DEFAULT_TENANT, None).await.unwrap();
        state.auth = Some(Arc::new(provider));
    }
    state.tenant_registry = Some(Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    )));
    state
}

async fn call(
    state: &AppState,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .unwrap();
    let response = super::router()
        .with_state(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn a_name_outside_the_rule_is_400_and_creates_nothing() {
    let state = state(true).await;
    for name in ["Acme Corp", "acme corp", "-acme", "acme_corp"] {
        let (status, body) = call(&state, "POST", "/", Some(json!({ "name": name }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
        assert!(
            body["error"].as_str().unwrap().contains("[a-z0-9-]"),
            "{body}"
        );
    }
    let (status, body) = call(&state, "GET", "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 1, "{body}");
}

#[tokio::test]
async fn an_unknown_tenant_is_404_for_status_and_quotas() {
    let state = state(true).await;
    let (status, body) = call(
        &state,
        "POST",
        "/ghost",
        Some(json!({ "status": "suspended" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = call(
        &state,
        "POST",
        "/ghost/quotas",
        Some(json!({ "max_active_jobs": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn deleting_the_default_tenant_is_400_and_keeps_it() {
    let state = state(true).await;
    let (status, body) = call(&state, "DELETE", &format!("/{DEFAULT_TENANT}"), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("suspend it instead"),
        "{body}"
    );
    let auth = state.auth.as_ref().unwrap();
    assert!(auth.get_tenant(DEFAULT_TENANT).await.unwrap().is_some());
}

#[tokio::test]
async fn tenant_management_without_auth_is_refused_but_not_as_a_credential_failure() {
    let state = state(false).await;
    let (status, body) = call(&state, "POST", "/", Some(json!({ "name": "acme" }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("requires auth"),
        "{body}"
    );
}

#[tokio::test]
async fn a_valid_lifecycle_still_succeeds() {
    let state = state(true).await;
    let (status, body) = call(&state, "POST", "/", Some(json!({ "name": "acme-corp" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        &state,
        "POST",
        "/acme-corp",
        Some(json!({ "status": "suspended" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "suspended");
}
