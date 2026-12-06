//! A tenant or user record that exists but cannot be read is an error, never
//! an absent record: the tenant gate, both list calls and the user lookup
//! report it, and the default tenant is not admitted past it.

use std::sync::Arc;

use cognigraph_auth::{
    AuthProvider, DEFAULT_TENANT, Role, TENANTS_COLLECTION, TenantStatus, USERS_COLLECTION,
};
use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::json;

async fn provider() -> (Arc<NativeBackend>, AuthProvider) {
    let backend = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(backend.clone()).await.unwrap();
    (backend, auth)
}

/// A tenant record as a newer build might write it: a status this build
/// does not know.
async fn unknown_status(backend: &NativeBackend, name: &str) {
    backend
        .create_document(
            TENANTS_COLLECTION,
            json!({ "_key": name, "name": name, "status": "paused", "created_at": 1 }),
        )
        .await
        .unwrap();
}

fn assert_unreadable(error: CogniGraphError, record: &str) {
    match &error {
        CogniGraphError::UnreadableRecord(message) => {
            assert!(message.contains(&format!("`{record}`")), "{message}")
        }
        other => panic!("expected an unreadable-record error, got {other:?}"),
    }
}

#[tokio::test]
async fn an_unreadable_tenant_record_is_an_error_not_an_unknown_tenant() {
    let (backend, auth) = provider().await;
    auth.create_tenant("bravo", None).await.unwrap();
    unknown_status(&backend, "acme").await;

    assert_unreadable(auth.get_tenant("acme").await.unwrap_err(), "acme");
    assert_unreadable(auth.tenant_allowed("acme").await.unwrap_err(), "acme");
    assert_unreadable(auth.list_tenants().await.unwrap_err(), "acme");
    // A readable tenant next to it is still read on its own.
    assert_eq!(
        auth.get_tenant("bravo").await.unwrap().unwrap().status,
        TenantStatus::Active
    );
    auth.tenant_allowed("bravo").await.unwrap();
    // An absent tenant is still unknown, not unreadable.
    assert!(matches!(
        auth.tenant_allowed("nowhere").await.unwrap_err(),
        CogniGraphError::Forbidden(_)
    ));
}

#[tokio::test]
async fn the_default_tenant_is_refused_when_its_record_cannot_be_read() {
    let (backend, auth) = provider().await;
    // No record at all: the implicit default tenant is admitted.
    auth.tenant_allowed(DEFAULT_TENANT).await.unwrap();
    unknown_status(&backend, DEFAULT_TENANT).await;
    assert_unreadable(
        auth.tenant_allowed(DEFAULT_TENANT).await.unwrap_err(),
        DEFAULT_TENANT,
    );
}

#[tokio::test]
async fn an_unreadable_user_record_is_an_error_in_the_list_and_the_lookup() {
    let (backend, auth) = provider().await;
    auth.create_user("vera", "password", Role::Viewer)
        .await
        .unwrap();
    backend
        .create_document(
            USERS_COLLECTION,
            json!({ "_key": "u-broken", "username": "otto", "role": "overlord", "tenant": "default" }),
        )
        .await
        .unwrap();
    assert_unreadable(auth.list_users().await.unwrap_err(), "u-broken");
    assert_unreadable(auth.get_user("u-broken").await.unwrap_err(), "u-broken");
    assert_unreadable(auth.session_user("u-broken").await.unwrap_err(), "u-broken");
    // An absent user is still absent.
    assert!(auth.get_user("u-missing").await.unwrap().is_none());
}
