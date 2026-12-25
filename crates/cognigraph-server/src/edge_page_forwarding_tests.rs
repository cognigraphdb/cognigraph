//! The guarded and tenant wrappers answer an edge page, and a lookup of the
//! edges between two vertices, from the same call of their inner store, never
//! by reading every edge of the vertex. The guarded backend applies its
//! system-collection checks to both.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use cognigraph_core::{
    CogniGraphError, CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::GuardedBackend;

/// A Native store that refuses to list every edge of a vertex, so a wrapper
/// that falls back to the trait's default page fails.
struct PagesOnly(NativeBackend);

#[async_trait]
impl GraphBackend for PagesOnly {
    fn backend_name(&self) -> &str {
        "pages-only"
    }
    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        self.0.create_document(collection, doc).await
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.0.get_document(collection, key).await
    }
    async fn update_document(&self, collection: &str, key: &str, patch: Value) -> Result<Value> {
        self.0.update_document(collection, key, patch).await
    }
    async fn replace_document(&self, collection: &str, key: &str, doc: Value) -> Result<Value> {
        self.0.replace_document(collection, key, doc).await
    }
    async fn delete_document(&self, collection: &str, key: &str) -> Result<bool> {
        self.0.delete_document(collection, key).await
    }
    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.0.list_documents(collection, limit, offset).await
    }
    async fn create_edge(&self, collection: &str, edge: Value) -> Result<DocumentId> {
        self.0.create_edge(collection, edge).await
    }
    async fn upsert_edge(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation: &str,
        props: Value,
    ) -> Result<Value> {
        self.0
            .upsert_edge(collection, from, to, relation, props)
            .await
    }
    async fn get_edges(&self, _: &str, _: &str, _: Direction) -> Result<Vec<Value>> {
        Err(CogniGraphError::BackendError(
            "an edge page read every edge of the vertex".into(),
        ))
    }
    async fn get_edges_page(
        &self,
        collection: &str,
        vertex_id: &str,
        direction: Direction,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<cognigraph_core::EdgePage> {
        self.0
            .get_edges_page(collection, vertex_id, direction, after_key, limit)
            .await
    }
    async fn edge_keys(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation: &str,
    ) -> Result<Vec<String>> {
        self.0.edge_keys(collection, from, to, relation).await
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        self.0.traverse(start, opts).await
    }
    async fn vector_search(
        &self,
        collection: &str,
        vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.0.vector_search(collection, vector, opts).await
    }
    async fn query(&self, query: &str, binds: HashMap<String, Value>) -> Result<Vec<Value>> {
        self.0.query(query, binds).await
    }
    async fn ensure_collection(&self, name: &str, kind: CollectionType) -> Result<()> {
        self.0.ensure_collection(name, kind).await
    }
    async fn ensure_index(&self, collection: &str, index: &IndexDef) -> Result<()> {
        self.0.ensure_index(collection, index).await
    }
    async fn drop_collection(&self, name: &str) -> Result<()> {
        self.0.drop_collection(name).await
    }
}

async fn seeded() -> Arc<PagesOnly> {
    let store = Arc::new(PagesOnly(NativeBackend::new()));
    for key in ["e1", "e2", "e3"] {
        store
            .create_edge(
                "links",
                json!({"_key": key, "_from": "notes/hub", "_to": format!("notes/{key}")}),
            )
            .await
            .unwrap();
    }
    store
}

async fn page_keys(backend: &dyn GraphBackend, after: Option<&str>) -> (Vec<String>, bool) {
    let page = backend
        .get_edges_page("links", "notes/hub", Direction::Outbound, after, 2)
        .await
        .unwrap();
    let keys = page
        .edges
        .iter()
        .map(|edge| edge["_key"].as_str().unwrap().to_string())
        .collect();
    (keys, page.has_more)
}

fn forbidden<T: std::fmt::Debug>(result: Result<T>) {
    assert!(
        matches!(result, Err(CogniGraphError::Forbidden(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn the_guarded_backend_forwards_pages_and_checks_them() {
    let store = seeded().await;
    let guarded = GuardedBackend::new(store.clone());
    assert_eq!(
        page_keys(&guarded, None).await,
        (vec!["e1".into(), "e2".into()], true)
    );
    assert_eq!(
        page_keys(&guarded, Some("e2")).await,
        (vec!["e3".into()], false)
    );

    forbidden(
        guarded
            .get_edges_page("_tokens", "notes/hub", Direction::Any, None, 2)
            .await,
    );
    forbidden(
        guarded
            .get_edges_page("links", "_users/admin", Direction::Any, None, 2)
            .await,
    );
    // An edge already in the store that reaches a system vertex is refused
    // when a page would return it, and not before.
    store
        .create_edge(
            "links",
            json!({"_key": "e4", "_from": "notes/hub", "_to": "_users/admin"}),
        )
        .await
        .unwrap();
    assert_eq!(
        page_keys(&guarded, None).await,
        (vec!["e1".into(), "e2".into()], true)
    );
    forbidden(
        guarded
            .get_edges_page("links", "notes/hub", Direction::Outbound, Some("e2"), 2)
            .await,
    );
}

#[tokio::test]
async fn the_guarded_backend_forwards_the_lookup_of_an_edge() {
    let store = seeded().await;
    let (from, to) = ("notes/hub", "notes/e9");
    let edge = json!({"_key": "e9", "_from": from, "_to": to, "relation_type": "r"});
    store.create_edge("links", edge).await.unwrap();
    let guarded = GuardedBackend::new(store);
    let found = guarded.edge_keys("links", from, to, "r").await;
    assert_eq!(found.unwrap(), ["e9"]);
}

/// What concerns a system collection or a system vertex is refused before the
/// store is touched.
#[tokio::test]
async fn the_guarded_backend_refuses_system_pages_before_storage() {
    let store = Arc::new(cognigraph_core::contract::NoAccessBackend::default());
    let guarded = GuardedBackend::new(store.clone());
    forbidden(
        guarded
            .get_edges_page("_tokens", "notes/hub", Direction::Any, None, 2)
            .await,
    );
    forbidden(
        guarded
            .get_edges_page("links", "_users/admin", Direction::Inbound, Some("e1"), 2)
            .await,
    );
    for (collection, from, to) in [
        ("_tokens", "notes/a", "notes/b"),
        ("links", "_users/admin", "notes/b"),
        ("links", "notes/a", "_users/admin"),
    ] {
        forbidden(guarded.edge_keys(collection, from, to, "r").await);
    }
    store.assert_unused();
}

#[cfg(feature = "enterprise")]
#[tokio::test]
async fn the_tenant_wrappers_forward_pages_to_the_tenants_store() {
    use crate::tenancy::{CURRENT_TENANT, RoutedBackend, TenantRegistry, TenantScoped};

    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(PagesOnly(NativeBackend::new())) as Arc<dyn GraphBackend>)),
        None,
    ));
    let acme = registry.store("acme").unwrap();
    for key in ["a1", "a2", "a3"] {
        acme.create_edge(
            "links",
            json!({"_key": key, "_from": "notes/hub", "_to": format!("notes/{key}")}),
        )
        .await
        .unwrap();
    }
    registry
        .store("other")
        .unwrap()
        .create_edge(
            "links",
            json!({"_key": "o1", "_from": "notes/hub", "_to": "notes/x"}),
        )
        .await
        .unwrap();

    let routed = Arc::new(RoutedBackend::new(registry.clone()));
    let routed_page = CURRENT_TENANT
        .scope("acme".into(), {
            let routed = routed.clone();
            async move { page_keys(routed.as_ref(), Some("a1")).await }
        })
        .await;
    assert_eq!(routed_page, (vec!["a2".into(), "a3".into()], false));

    let scoped = CURRENT_TENANT
        .scope("acme".into(), async {
            TenantScoped::new("acme".into(), routed.clone() as Arc<dyn GraphBackend>)
        })
        .await;
    assert_eq!(
        page_keys(&scoped, None).await,
        (vec!["a1".into(), "a2".into()], true)
    );
    assert_eq!(
        page_keys(&scoped, Some("a2")).await,
        (vec!["a3".into()], false)
    );

    // The same for the edges between two vertices.
    let (from, to) = ("notes/hub", "notes/z");
    let edge = json!({"_key": "a9", "_from": from, "_to": to, "relation_type": "r"});
    acme.create_edge("links", edge).await.unwrap();
    for (tenant, keys) in [("acme", vec!["a9"]), ("other", vec![])] {
        let found = CURRENT_TENANT
            .scope(tenant.into(), routed.edge_keys("links", from, to, "r"))
            .await;
        assert_eq!(found.unwrap(), keys, "{tenant}");
    }
    let found = scoped.edge_keys("links", from, to, "r").await;
    assert_eq!(found.unwrap(), ["a9"]);
}
