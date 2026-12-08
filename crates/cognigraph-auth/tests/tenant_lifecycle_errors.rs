//! Tenant lifecycle refusals are about the request or the tenant, never
//! about the caller's credentials: a bad name and the default tenant's
//! deletion are validation errors, an unknown tenant is not found.

use std::sync::Arc;

use cognigraph_auth::{AuthProvider, DEFAULT_TENANT, TenantStatus};
use cognigraph_core::CogniGraphError;
use cognigraph_native::NativeBackend;

async fn provider() -> AuthProvider {
    AuthProvider::new(Arc::new(NativeBackend::new()))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_name_outside_the_rule_is_a_validation_error() {
    let auth = provider().await;
    let long = "a".repeat(64);
    for name in [
        "Acme Corp",
        "acme corp",
        "Acme",
        "",
        "-acme",
        "acme_corp",
        "acmé",
        long.as_str(),
    ] {
        match auth.create_tenant(name, None).await {
            Err(CogniGraphError::ValidationError(message)) => {
                assert!(message.contains("[a-z0-9-]"), "{name:?}: {message}")
            }
            other => panic!("{name:?}: {other:?}"),
        }
        assert!(auth.get_tenant(name).await.unwrap().is_none(), "{name:?}");
    }
    // The rule's edges are accepted.
    for name in ["a", "acme-corp", "0acme", &"b".repeat(63)] {
        auth.create_tenant(name, None).await.unwrap();
    }
}

#[tokio::test]
async fn an_unknown_tenant_is_not_found() {
    let auth = provider().await;
    for outcome in [
        auth.set_tenant_status("ghost", TenantStatus::Suspended)
            .await
            .map(|_| ()),
        auth.set_tenant_quotas("ghost", None).await.map(|_| ()),
    ] {
        match outcome {
            Err(CogniGraphError::DocumentNotFound { collection, key }) => {
                assert_eq!((collection.as_str(), key.as_str()), ("tenants", "ghost"))
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn deleting_the_default_tenant_is_a_validation_error() {
    let auth = provider().await;
    auth.create_tenant(DEFAULT_TENANT, None).await.unwrap();
    for outcome in [
        auth.begin_tenant_deletion(DEFAULT_TENANT).await.map(|_| ()),
        auth.delete_tenant(DEFAULT_TENANT).await.map(|_| ()),
    ] {
        match outcome {
            Err(CogniGraphError::ValidationError(message)) => {
                assert!(message.contains("suspend it instead"), "{message}")
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(auth.get_tenant(DEFAULT_TENANT).await.unwrap().is_some());
}
