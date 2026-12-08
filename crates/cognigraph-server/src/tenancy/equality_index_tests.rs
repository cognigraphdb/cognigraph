//! The access-path question reaches the tenant's own store: one tenant's
//! constraint never describes another tenant's reads.

use std::sync::Arc;

use cognigraph_core::{GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;

use super::{CURRENT_TENANT, RoutedBackend, TenantRegistry, TenantScoped};

fn email() -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["email".into()],
        unique: true,
        sparse: false,
        name: None,
    }
}

#[tokio::test]
async fn each_tenant_answers_from_its_own_indexes() {
    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_tenant| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    ));
    let routed = Arc::new(RoutedBackend::new(registry));
    let path = vec!["email".to_string()];

    CURRENT_TENANT
        .scope("acme".to_string(), async {
            routed.ensure_index("users", &email()).await.unwrap();
            assert_eq!(
                routed
                    .equality_index("users", &path, None)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("email_unique")
            );
        })
        .await;
    CURRENT_TENANT
        .scope("beta".to_string(), async {
            assert_eq!(
                routed.equality_index("users", &path, None).await.unwrap(),
                None
            );
        })
        .await;

    // A scoped handle carries its tenant with it.
    let acme = TenantScoped::new("acme".into(), routed.clone());
    let beta = TenantScoped::new("beta".into(), routed);
    assert_eq!(
        acme.equality_index("users", &path, None)
            .await
            .unwrap()
            .as_deref(),
        Some("email_unique")
    );
    assert_eq!(
        beta.equality_index("users", &path, None).await.unwrap(),
        None
    );
}
