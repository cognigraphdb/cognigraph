//! Startup recovery stops on a tenant record it cannot read, naming it,
//! instead of skipping the tenant and its recoverable work.

use std::sync::Arc;

use cognigraph_auth::{AuthProvider, TENANTS_COLLECTION};
use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::json;

use crate::state::AppState;
use crate::tenancy::{RecoveryLedger, RoutedBackend, TenantRegistry, recover_at_startup};

#[tokio::test]
async fn an_unreadable_tenant_record_stops_startup_recovery_by_name() {
    let control = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    auth.create_tenant("bravo", None).await.unwrap();
    control
        .create_document(
            TENANTS_COLLECTION,
            json!({ "_key": "acme", "name": "acme", "status": "paused", "created_at": 1 }),
        )
        .await
        .unwrap();
    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    ));
    let mut state = AppState::new_shared(Arc::new(RoutedBackend::new(registry.clone())));
    state.tenant_registry = Some(registry);
    state.auth = Some(Arc::new(auth));
    state.tenant_recovery = Arc::new(RecoveryLedger::default());

    let error = recover_at_startup(&state).await.unwrap_err();
    match &error {
        CogniGraphError::UnreadableRecord(message) => {
            assert!(message.contains("`acme`"), "{message}")
        }
        other => panic!("expected an unreadable-record error, got {other:?}"),
    }
    state.jobs.shutdown().await;
}
