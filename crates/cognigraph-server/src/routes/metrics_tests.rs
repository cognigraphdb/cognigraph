//! `/metrics` spans every tenant of the process, so with authentication on
//! it answers only a credential whose role grants the Admin scope (the host
//! administrator's TenantAdmin scope in multi-tenant mode).

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use cognigraph_auth::{AuthProvider, Role};
use cognigraph_native::NativeBackend;
use tower::ServiceExt;

use super::*;

async fn scrape(app: &Router, token: Option<&str>) -> (StatusCode, String) {
    let mut request = Request::get("/metrics");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn with_authentication_on_metrics_need_an_admin_credential() {
    let backend = Arc::new(NativeBackend::new());
    let auth = Arc::new(AuthProvider::new(backend.clone()).await.unwrap());
    let admin = auth
        .create_user("ops", "synthetic-ops-password", Role::Admin)
        .await
        .unwrap();
    let viewer = auth
        .create_user("watcher", "synthetic-watcher-password", Role::Viewer)
        .await
        .unwrap();
    let admin_token = auth
        .create_token(&admin.key, "scrape", None)
        .await
        .unwrap()
        .token;
    let viewer_token = auth
        .create_token(&viewer.key, "look", None)
        .await
        .unwrap()
        .token;
    let mut state = AppState::new_shared(backend);
    state.auth = Some(auth);
    let app = router(&state, Arc::new(Metrics::new())).with_state(state);

    assert_eq!(scrape(&app, None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        scrape(&app, Some("cg_unknown")).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        scrape(&app, Some(&viewer_token)).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, body) = scrape(&app, Some(&admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("cognigraph_requests_total"), "{body}");
}

#[tokio::test]
async fn with_authentication_off_metrics_answer_without_a_credential() {
    let state = AppState::new(NativeBackend::new());
    let app = router(&state, Arc::new(Metrics::new())).with_state(state);
    let (status, body) = scrape(&app, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("cognigraph_requests_total"), "{body}");
}

/// In multi-tenant mode an Admin is one tenant's administrator, and the
/// counters span every tenant, so only the host administrator reads them.
#[cfg(feature = "enterprise")]
#[tokio::test]
async fn in_multi_tenant_mode_only_the_host_administrator_reads_metrics() {
    use cognigraph_core::GraphBackend;

    use crate::tenancy::{RoutedBackend, TenantRegistry};

    let control = Arc::new(NativeBackend::new());
    let auth = Arc::new(AuthProvider::new(control).await.unwrap());
    auth.create_tenant(cognigraph_auth::DEFAULT_TENANT, None)
        .await
        .unwrap();
    auth.create_tenant("acme", None).await.unwrap();
    let host = auth
        .create_user("host", "synthetic-host-password", Role::HostAdmin)
        .await
        .unwrap();
    let tenant_admin = auth
        .create_user_in("acme-admin", "synthetic-acme-password", Role::Admin, "acme")
        .await
        .unwrap();
    let host_token = cognigraph_auth::jwt::issue(&host, 0, "synthetic-secret", 3600);
    let tenant_token = cognigraph_auth::jwt::issue(&tenant_admin, 0, "synthetic-secret", 3600);
    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    ));
    let mut state = AppState::new_shared(Arc::new(RoutedBackend::new(registry.clone())));
    state.tenant_registry = Some(registry);
    state.auth = Some(auth);
    state = state.with_jwt("synthetic-secret".into(), 3600);
    let app = router(&state, Arc::new(Metrics::new())).with_state(state);

    assert_eq!(
        scrape(&app, Some(&tenant_token)).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, body) = scrape(&app, Some(&host_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("cognigraph_requests_total"), "{body}");
}
