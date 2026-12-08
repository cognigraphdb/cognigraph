//! Control-store markers for tenants that may hold recoverable work. Startup
//! opens only the marked tenants' stores; before the markers are known to be
//! complete (a store written by an older version) it opens every tenant's.

use std::sync::Arc;

use cognigraph_auth::AuthProvider;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;

async fn provider() -> (Arc<NativeBackend>, AuthProvider) {
    let backend = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(backend.clone()).await.unwrap();
    (backend, auth)
}

#[tokio::test]
async fn markers_are_unknown_until_declared_complete() {
    let (_, auth) = provider().await;
    assert_eq!(auth.pending_work().await.unwrap(), None);
    auth.mark_pending_work("acme").await.unwrap();
    assert_eq!(auth.pending_work().await.unwrap(), None, "not yet complete");
    auth.pending_work_complete().await.unwrap();
    assert_eq!(
        auth.pending_work().await.unwrap(),
        Some(["acme".to_string()].into())
    );
}

#[tokio::test]
async fn marking_is_idempotent_and_clearing_removes_only_that_tenant() {
    let (_, auth) = provider().await;
    auth.pending_work_complete().await.unwrap();
    auth.pending_work_complete().await.unwrap();
    for tenant in ["acme", "bravo", "acme", "default"] {
        auth.mark_pending_work(tenant).await.unwrap();
    }
    auth.clear_pending_work("acme").await.unwrap();
    auth.clear_pending_work("never-marked").await.unwrap();
    assert_eq!(
        auth.pending_work().await.unwrap(),
        Some(["bravo".to_string(), "default".to_string()].into())
    );
    // Marking again after a clear writes the marker again.
    auth.mark_pending_work("acme").await.unwrap();
    assert!(auth.pending_work().await.unwrap().unwrap().contains("acme"));
}

#[tokio::test]
async fn markers_are_durable_across_a_new_provider() {
    let (backend, first) = provider().await;
    first.pending_work_complete().await.unwrap();
    first.mark_pending_work("acme").await.unwrap();
    let restarted = AuthProvider::new(backend.clone()).await.unwrap();
    assert_eq!(
        restarted.pending_work().await.unwrap(),
        Some(["acme".to_string()].into())
    );
    // A marker removed behind the provider's back is written again: the
    // in-memory shortcut never skips a missing durable marker after a restart.
    backend
        .delete_document("_tenant_work", "acme")
        .await
        .unwrap();
    let again = AuthProvider::new(backend.clone()).await.unwrap();
    again.mark_pending_work("acme").await.unwrap();
    assert!(
        again
            .pending_work()
            .await
            .unwrap()
            .unwrap()
            .contains("acme")
    );
}

#[tokio::test]
async fn markers_do_not_create_a_collection_in_a_store_that_never_uses_them() {
    let (backend, auth) = provider().await;
    let _ = auth.pending_work().await.unwrap();
    let names: Vec<String> = backend
        .list_collections()
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert!(!names.contains(&"_tenant_work".to_string()), "{names:?}");
}
