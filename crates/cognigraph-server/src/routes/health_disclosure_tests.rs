//! What the unauthenticated probes may say: no tenant names and no backend
//! error text. In multi-tenant mode readiness checks the control store, or
//! the data directory without authentication, and opens no tenant store.

use super::*;
use cognigraph_core::CogniGraphError;

#[test]
fn a_failed_database_probe_carries_no_backend_error_text() {
    let (status, Json(body)) = database_response(Err(CogniGraphError::ConnectionError(
        "redb: /srv/data/acme.redb: permission denied".into(),
    )));
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["database"], "disconnected");
    let text = body.to_string();
    assert!(!text.contains("acme"), "{text}");
    assert!(!text.contains("/srv"), "{text}");
    assert!(!text.contains("permission"), "{text}");
}

#[cfg(feature = "enterprise")]
#[test]
fn a_failed_jobs_probe_names_no_tenant_and_no_error() {
    let (status, Json(body)) = jobs_response(Err(
        "tenant `acme` collection: redb error at /srv/data/acme.redb".into(),
    ));
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["jobs"], "unavailable");
    let text = body.to_string();
    assert!(!text.contains("acme"), "{text}");
    assert!(!text.contains("redb"), "{text}");
}

#[cfg(feature = "enterprise")]
mod multi_tenant {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use cognigraph_auth::AuthProvider;
    use cognigraph_core::GraphBackend;
    use cognigraph_native::NativeBackend;

    use super::*;
    use crate::tenancy::{RoutedBackend, TenantRegistry};

    fn state(dir: &std::path::Path, opened: Arc<AtomicUsize>) -> (AppState, Arc<TenantRegistry>) {
        let registry = Arc::new(
            TenantRegistry::new(
                Box::new(move |_| {
                    opened.fetch_add(1, Ordering::SeqCst);
                    Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)
                }),
                None,
            )
            .with_data_dir(dir.to_path_buf()),
        );
        let mut state = AppState::new_shared(Arc::new(RoutedBackend::new(registry.clone())));
        state.tenant_registry = Some(registry.clone());
        (state, registry)
    }

    #[tokio::test]
    async fn readiness_with_authentication_checks_the_control_store_and_opens_no_tenant_store() {
        let dir = tempfile::tempdir().unwrap();
        let opened = Arc::new(AtomicUsize::new(0));
        let (mut state, registry) = state(dir.path(), opened.clone());
        let control = Arc::new(NativeBackend::new());
        state.auth = Some(Arc::new(AuthProvider::new(control).await.unwrap()));

        let (status, _) = database_check(State(state)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(opened.load(Ordering::SeqCst), 0, "no tenant store opened");
        assert!(registry.open_tenants().is_empty());
    }

    #[tokio::test]
    async fn readiness_without_authentication_checks_the_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let opened = Arc::new(AtomicUsize::new(0));
        let (state, _) = state(dir.path(), opened.clone());
        assert_eq!(database_check(State(state)).await.0, StatusCode::OK);

        let missing = dir.path().join("gone");
        let (state, _) = self::state(&missing, opened.clone());
        assert_eq!(
            database_check(State(state)).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(opened.load(Ordering::SeqCst), 0, "no tenant store opened");
        assert!(!missing.exists(), "the probe creates nothing");
    }
}
