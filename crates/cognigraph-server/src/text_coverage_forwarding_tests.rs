//! The guarded and tenant wrappers pass a text search's term coverage
//! through from their inner store, and the guarded backend applies the same
//! system-collection checks to it as to a plain text search.

use std::sync::Arc;

use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::GuardedBackend;

fn fields() -> Vec<String> {
    vec!["content".into()]
}

async fn native() -> Arc<dyn GraphBackend> {
    let backend = NativeBackend::new();
    backend
        .create_document(
            "notes",
            json!({"_key": "n1", "content": "aspirin for pain"}),
        )
        .await
        .unwrap();
    Arc::new(backend)
}

#[tokio::test]
async fn guarded_backend_passes_coverage_through() {
    let guarded = GuardedBackend::new(native().await);
    let known = guarded
        .text_search_with_coverage("notes", "aspirin pain", &fields(), 10)
        .await
        .unwrap();
    assert_eq!(known.term_coverage, Some(1.0));
    assert_eq!(known.hits.len(), 1);
    let unknown = guarded
        .text_search_with_coverage("notes", "dor de cabeça", &fields(), 10)
        .await
        .unwrap();
    assert_eq!(unknown.term_coverage, Some(0.0));
    assert!(unknown.hits.is_empty());
}

#[tokio::test]
async fn guarded_backend_refuses_system_collections() {
    let guarded = GuardedBackend::new(native().await);
    let refused = guarded
        .text_search_with_coverage("_users", "admin", &fields(), 10)
        .await;
    assert!(
        matches!(refused, Err(CogniGraphError::Forbidden(_))),
        "{refused:?}"
    );
}

#[cfg(feature = "enterprise")]
#[tokio::test]
async fn tenant_wrappers_pass_coverage_through() {
    use crate::tenancy::{CURRENT_TENANT, RoutedBackend, TenantRegistry, TenantScoped};

    let scoped = TenantScoped::new("acme".into(), native().await);
    let result = scoped
        .text_search_with_coverage("notes", "aspirin", &fields(), 10)
        .await
        .unwrap();
    assert_eq!(result.term_coverage, Some(1.0));

    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    ));
    let routed = RoutedBackend::new(registry);
    CURRENT_TENANT
        .scope("acme".to_string(), async {
            routed
                .create_document("notes", json!({"_key": "n1", "content": "aspirin"}))
                .await
                .unwrap();
            let result = routed
                .text_search_with_coverage("notes", "aspirin dor", &fields(), 10)
                .await
                .unwrap();
            let coverage = result.term_coverage.unwrap();
            assert!(coverage > 0.0 && coverage < 1.0, "{coverage}");
        })
        .await;
}
