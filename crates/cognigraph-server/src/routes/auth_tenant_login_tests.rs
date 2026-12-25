//! Sign-in over HTTP when two tenants hold the same username: the optional
//! `tenant` field picks the account; without it the password decides.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_auth::{AuthProvider, Role};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::state::AppState;

async fn state() -> AppState {
    let backend = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(backend.clone()).await.unwrap();
    for (tenant, password, role) in [
        ("acme", "shared-password", Role::Editor),
        ("bravo", "shared-password", Role::Viewer),
        ("charlie", "charlie-password", Role::Admin),
    ] {
        auth.create_tenant(tenant, None).await.unwrap();
        auth.create_user_in("ann", password, role, tenant)
            .await
            .unwrap();
    }
    let mut state = AppState::new_shared(backend);
    state.auth = Some(Arc::new(auth));
    state.tenant_registry = Some(Arc::new(crate::tenancy::TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    )));
    state.with_jwt("tenant-login-secret".into(), 3600)
}

async fn login(state: &AppState, body: Value) -> (StatusCode, Value) {
    let response = super::router(state.clone())
        .with_state(state.clone())
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 100_000).await.unwrap();
    (
        status,
        serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body))),
    )
}

#[tokio::test]
async fn the_tenant_field_picks_the_account() {
    let state = state().await;
    for (tenant, role) in [("acme", "editor"), ("bravo", "viewer")] {
        let (status, body) = login(
            &state,
            json!({ "username": "ann", "password": "shared-password", "tenant": tenant }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            (body["tenant"].as_str(), body["role"].as_str()),
            (Some(tenant), Some(role))
        );
    }
    // The password of another tenant's account does not open this one.
    let (status, _) = login(
        &state,
        json!({ "username": "ann", "password": "shared-password", "tenant": "charlie" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn without_a_tenant_the_password_decides() {
    let state = state().await;
    let (status, body) = login(
        &state,
        json!({ "username": "ann", "password": "charlie-password" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["tenant"], "charlie");

    let (status, body) = login(
        &state,
        json!({ "username": "ann", "password": "shared-password" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A client tells this answer from a wrong password by its code and asks
    // for the tenant.
    assert_eq!(
        body,
        json!({
            "error": "Authentication error: these credentials open accounts in more than one tenant; sign in with `tenant`",
            "code": "tenant_required",
        })
    );

    let (status, body) = login(&state, json!({ "username": "ann", "password": "wrong" })).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.to_string().contains("invalid credentials"), "{body}");
    assert_eq!(body["code"], "unauthorized", "{body}");
}
