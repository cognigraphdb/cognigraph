//! The trait's default `get_edges_page` (a backend that implements only
//! `get_edges`) meets the page contract; Native's own pages meet it through
//! the full conformance suite in every storage mode.

use std::collections::HashMap;

use async_trait::async_trait;
use cognigraph_core::contract::{edge_keys_contract, edge_page_contract};
use cognigraph_core::{
    CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result, SearchHit,
    TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::Value;

/// A Native store seen through the trait's default `get_edges_page`: every
/// method it forwards is required, so the default is the one that runs.
struct DefaultPaging(NativeBackend);

#[async_trait]
impl GraphBackend for DefaultPaging {
    fn backend_name(&self) -> &str {
        "default-paging"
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
    async fn get_edges(&self, collection: &str, id: &str, dir: Direction) -> Result<Vec<Value>> {
        // Reverse key order: the default must sort, not trust the order.
        let mut edges = self.0.get_edges(collection, id, dir).await?;
        edges.reverse();
        Ok(edges)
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

#[tokio::test]
async fn the_default_lookup_of_an_edge_meets_the_contract() {
    edge_keys_contract(&DefaultPaging(NativeBackend::new()), "default").await;
}

#[tokio::test]
async fn the_default_pages_meet_the_contract() {
    edge_page_contract(&DefaultPaging(NativeBackend::new()), "default").await;
}
