//! A tenant deletion is recorded on the tenant record before any file moves,
//! so a deletion that fails or is interrupted stays visible, fenced and
//! finishable instead of leaving a store file that nothing owns.

use std::sync::Arc;

use cognigraph_auth::{AuthProvider, DEFAULT_TENANT, Role, TENANTS_COLLECTION, TenantStatus};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::json;

async fn provider() -> (Arc<NativeBackend>, AuthProvider) {
    let backend = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(backend.clone()).await.unwrap();
    (backend, auth)
}

#[tokio::test]
async fn beginning_a_deletion_suspends_and_marks_the_record() {
    let (_, auth) = provider().await;
    let created = auth.create_tenant("acme", None).await.unwrap();
    assert_eq!(created.deleting_since, None);

    let marked = auth.begin_tenant_deletion("acme").await.unwrap().unwrap();
    assert_eq!(marked.status, TenantStatus::Suspended);
    let since = marked.deleting_since.expect("deletion intent recorded");
    assert_eq!(marked.incarnation, created.incarnation);

    let stored = auth.get_tenant("acme").await.unwrap().unwrap();
    assert_eq!(stored.status, TenantStatus::Suspended);
    assert_eq!(stored.deleting_since, Some(since));
    assert!(auth.tenant_allowed("acme").await.is_err());

    // A repeated call keeps the first intent.
    let again = auth.begin_tenant_deletion("acme").await.unwrap().unwrap();
    assert_eq!(again.deleting_since, Some(since));
}

#[tokio::test]
async fn beginning_a_deletion_of_an_absent_tenant_reports_none() {
    let (_, auth) = provider().await;
    assert!(auth.begin_tenant_deletion("ghost").await.unwrap().is_none());
    assert!(auth.get_tenant("ghost").await.unwrap().is_none());
}

#[tokio::test]
async fn the_default_tenant_cannot_begin_a_deletion() {
    let (_, auth) = provider().await;
    auth.create_tenant(DEFAULT_TENANT, None).await.unwrap();
    assert!(auth.begin_tenant_deletion(DEFAULT_TENANT).await.is_err());
    let stored = auth.get_tenant(DEFAULT_TENANT).await.unwrap().unwrap();
    assert_eq!(stored.status, TenantStatus::Active);
    assert_eq!(stored.deleting_since, None);
}

#[tokio::test]
async fn a_tenant_being_deleted_cannot_be_reactivated_recreated_or_given_an_admin() {
    let (_, auth) = provider().await;
    auth.create_tenant("acme", None).await.unwrap();
    auth.begin_tenant_deletion("acme").await.unwrap();

    let error = auth
        .set_tenant_status("acme", TenantStatus::Active)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("being deleted"), "{error}");
    // Suspending again is harmless and keeps the intent.
    auth.set_tenant_status("acme", TenantStatus::Suspended)
        .await
        .unwrap();
    assert!(
        auth.get_tenant("acme")
            .await
            .unwrap()
            .unwrap()
            .deleting_since
            .is_some()
    );

    let error = auth
        .create_tenant("acme", None)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("being deleted"), "{error}");
    assert!(
        auth.bootstrap_tenant_admin("acme", "acme-admin", "secret-123")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn finishing_the_deletion_removes_the_record_and_its_users() {
    let (_, auth) = provider().await;
    auth.create_tenant("acme", None).await.unwrap();
    auth.create_user_in("ann", "pw-123456", Role::Editor, "acme")
        .await
        .unwrap();
    auth.begin_tenant_deletion("acme").await.unwrap();
    assert!(auth.delete_tenant("acme").await.unwrap());
    assert!(auth.get_tenant("acme").await.unwrap().is_none());
    assert!(auth.list_users().await.unwrap().is_empty());

    // The name is free again and starts without an intent.
    let recreated = auth.create_tenant("acme", None).await.unwrap();
    assert_eq!(recreated.deleting_since, None);
    assert_eq!(recreated.status, TenantStatus::Active);
}

#[tokio::test]
async fn records_written_before_the_intent_field_read_as_not_deleting() {
    let (backend, auth) = provider().await;
    backend
        .create_document(
            TENANTS_COLLECTION,
            json!({ "_key": "legacy", "name": "legacy", "status": "active", "created_at": 7 }),
        )
        .await
        .unwrap();
    let legacy = auth.get_tenant("legacy").await.unwrap().unwrap();
    assert_eq!(legacy.deleting_since, None);

    // A record without an intent is stored without the field.
    auth.create_tenant("acme", None).await.unwrap();
    let raw = backend
        .get_document(TENANTS_COLLECTION, "acme")
        .await
        .unwrap()
        .unwrap();
    assert!(raw.get("deleting_since").is_none(), "{raw}");
}
