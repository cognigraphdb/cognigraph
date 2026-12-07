//! A tenant holding signed governance authority while the server has no
//! governance root (`COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY` dropped in a
//! redeploy) degrades that tenant's governance; the server starts and the
//! other tenants are served.

use std::collections::HashMap;
use std::sync::Mutex;

use cognigraph_auth::AuthProvider;

use super::*;
use crate::tenancy::{RecoveryLedger, RoutedBackend, TenantRegistry, recover_at_startup};

#[tokio::test]
async fn a_missing_root_degrades_the_tenant_holding_authority_and_the_server_starts() {
    let root = SigningKeyMaterial::generate(KeyPurpose::TrustRoot).unwrap();
    let promoter = SigningKeyMaterial::generate(KeyPurpose::Promoter).unwrap();
    let key = certified_key(&root, &promoter, "promoter-principal", "promoter-user", 300);
    let stores: Arc<Mutex<HashMap<String, Arc<NativeBackend>>>> = Arc::default();
    let default_store = Arc::new(NativeBackend::new());
    default_store
        .ensure_collection(GOVERNANCE_KEYS_COLLECTION, CollectionType::Document)
        .await
        .unwrap();
    default_store
        .create_document(
            GOVERNANCE_KEYS_COLLECTION,
            serde_json::to_value(&key).unwrap(),
        )
        .await
        .unwrap();
    stores.lock().unwrap().insert(TENANT.into(), default_store);
    let registry = {
        let stores = stores.clone();
        Arc::new(TenantRegistry::new(
            Box::new(move |tenant| {
                Ok(stores
                    .lock()
                    .unwrap()
                    .entry(tenant.to_string())
                    .or_insert_with(|| Arc::new(NativeBackend::new()))
                    .clone() as Arc<dyn GraphBackend>)
            }),
            None,
        ))
    };
    let control = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(control).await.unwrap();
    auth.create_tenant("bravo", None).await.unwrap();
    let mut state = AppState::new_shared(Arc::new(RoutedBackend::new(registry.clone())));
    state.tenant_registry = Some(registry);
    state.auth = Some(Arc::new(auth));
    state.tenant_recovery = Arc::new(RecoveryLedger::default());

    recover_at_startup(&state).await.unwrap();
    assert_eq!(state.tenant_recovery.failed(), [TENANT]);
    let health = state.promotions.health().unwrap_err();
    assert!(
        health.contains(TENANT) && health.contains("COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY"),
        "{health}"
    );
    assert!(state.promotions.ensure_mutations_healthy(TENANT).is_err());
    state.promotions.ensure_mutations_healthy("bravo").unwrap();
    state.jobs.health().unwrap();
    state.jobs.shutdown().await;
}
