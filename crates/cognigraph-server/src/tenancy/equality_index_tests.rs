//! The access-path question reaches the tenant's own store: one tenant's
//! constraint never describes another tenant's reads.

use std::sync::Arc;

use cognigraph_core::{
    FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp, SortOrder, Summary,
};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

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

/// How many documents there are, and which index a filter read, are asked
/// of the tenant's own store too.
#[tokio::test]
async fn each_tenant_answers_for_its_own_documents() {
    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_tenant| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    ));
    let routed = Arc::new(RoutedBackend::new(registry));
    let filter = [FieldPredicate {
        path: vec!["email".into()],
        op: PredicateOp::Eq,
        value: json!("a@x"),
    }];
    for (tenant, documents, indexed) in [("acme", 2, true), ("beta", 1, false)] {
        let scoped = TenantScoped::new(tenant.into(), routed.clone());
        if indexed {
            scoped.ensure_index("users", &email()).await.unwrap();
        }
        for i in 0..documents {
            scoped
                .create_document(
                    "users",
                    json!({"_key": format!("u{i}"), "email": format!("{i}@x")}),
                )
                .await
                .unwrap();
        }
        let expected = indexed.then_some("email_unique");
        let count = scoped.document_count("users").await.unwrap();
        assert_eq!(count, Some(documents), "{tenant}");
        let by = scoped.filter_index("users", &filter).await.unwrap();
        assert_eq!(by.as_ref().map(|by| by.index.as_str()), expected);
        let last = SortOrder {
            paths: vec![vec!["email".into()]],
            descending: true,
        };
        let (told, first) = in_order(&scoped, &last).await;
        assert_eq!(told.as_deref(), expected, "{tenant}");
        assert_eq!(first, indexed.then(|| json!("1@x")), "{tenant}");
        let greatest = indexed.then(|| json!("1@x"));
        let known = summaries(&scoped).await;
        assert_eq!(known, (indexed, Some(documents), greatest.clone()));
        // The router, inside the tenant's scope.
        CURRENT_TENANT
            .scope(tenant.to_string(), async {
                let count = routed.document_count("users").await.unwrap();
                assert_eq!(count, Some(documents), "{tenant}");
                let by = routed.filter_index("users", &filter).await.unwrap();
                assert_eq!(by.as_ref().map(|by| by.index.as_str()), expected);
                let known = summaries(routed.as_ref()).await;
                assert_eq!(known, (indexed, Some(documents), greatest));
                let (told, first) = in_order(routed.as_ref(), &last).await;
                assert_eq!(told.as_deref(), expected, "{tenant}");
                assert_eq!(first, indexed.then(|| json!("1@x")), "{tenant}");
            })
            .await;
    }
}

/// The index a sort can be read by, and the address of the first document it
/// gives.
async fn in_order(backend: &dyn GraphBackend, sort: &SortOrder) -> (Option<String>, Option<Value>) {
    let told = backend
        .ordered_index("users", &[], Some(sort))
        .await
        .unwrap();
    let found = backend
        .list_documents_sorted("users", &[], sort, None, 1)
        .await
        .unwrap();
    let first = found.map(|mut found| found.documents[0]["email"].take());
    (told.map(|told| told.by.index), first)
}

/// Whether the greatest address can be known from an index, how many users
/// there are, and that address.
async fn summaries(backend: &dyn GraphBackend) -> (bool, Option<usize>, Option<Value>) {
    let greatest = [Summary::Max(vec!["email".into()])];
    let by = backend.summary_indexes("users", &[], &greatest).await;
    let one = async |wanted: &[Summary]| {
        let told = backend.summarize("users", &[], wanted).await.unwrap();
        told.map(|mut told| told[0].value.take())
    };
    let count = one(&[Summary::Count]).await;
    let count = count.map(|count| count.as_u64().unwrap() as usize);
    (by.unwrap().is_some(), count, one(&greatest).await)
}
