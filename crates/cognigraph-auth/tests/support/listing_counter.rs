//! A Native store that counts whole-collection listings, so a test can tell
//! a lookup that reads one record through an index from one that scans.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use cognigraph_core::types::*;
use cognigraph_core::{GraphBackend, Result};
use cognigraph_native::NativeBackend;
use serde_json::Value;

pub struct ListingCounter {
    inner: NativeBackend,
    listings: Mutex<HashMap<String, usize>>,
}

impl ListingCounter {
    pub fn new() -> Self {
        Self {
            inner: NativeBackend::new(),
            listings: Mutex::new(HashMap::new()),
        }
    }

    fn count(&self, collection: &str) {
        *self
            .listings
            .lock()
            .unwrap()
            .entry(collection.to_owned())
            .or_default() += 1;
    }

    /// Whole-collection listings of `collection` since the last call.
    pub fn take(&self, collection: &str) -> usize {
        self.listings
            .lock()
            .unwrap()
            .remove(collection)
            .unwrap_or(0)
    }
}

#[async_trait]
impl GraphBackend for ListingCounter {
    fn backend_name(&self) -> &str {
        "listing-counter"
    }
    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        self.inner.create_document(collection, doc).await
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.inner.get_document(collection, key).await
    }
    async fn update_document(&self, collection: &str, key: &str, update: Value) -> Result<Value> {
        self.inner.update_document(collection, key, update).await
    }
    async fn replace_document(&self, collection: &str, key: &str, doc: Value) -> Result<Value> {
        self.inner.replace_document(collection, key, doc).await
    }
    async fn delete_document(&self, collection: &str, key: &str) -> Result<bool> {
        self.inner.delete_document(collection, key).await
    }
    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.count(collection);
        self.inner.list_documents(collection, limit, offset).await
    }
    async fn list_documents_projected(
        &self,
        collection: &str,
        fields: &[String],
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.count(collection);
        self.inner
            .list_documents_projected(collection, fields, limit, offset)
            .await
    }
    async fn list_documents_filtered(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        // Counted as a listing unless Native answers it from an index.
        let indexed = match predicates {
            [only] if only.op == PredicateOp::Eq => self
                .inner
                .equality_index(collection, &only.path, Some(&only.value))
                .await?
                .is_some(),
            _ => false,
        };
        if !indexed {
            self.count(collection);
        }
        self.inner
            .list_documents_filtered(collection, predicates, fields, limit, offset)
            .await
    }
    async fn create_edge(&self, collection: &str, edge: Value) -> Result<DocumentId> {
        self.inner.create_edge(collection, edge).await
    }
    async fn upsert_edge(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation_type: &str,
        data: Value,
    ) -> Result<Value> {
        self.inner
            .upsert_edge(collection, from, to, relation_type, data)
            .await
    }
    async fn get_edges(
        &self,
        collection: &str,
        vertex_id: &str,
        direction: Direction,
    ) -> Result<Vec<Value>> {
        self.inner.get_edges(collection, vertex_id, direction).await
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        self.inner.traverse(start, opts).await
    }
    async fn vector_search(
        &self,
        collection: &str,
        query: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.inner.vector_search(collection, query, opts).await
    }
    async fn query(&self, query: &str, bind_vars: HashMap<String, Value>) -> Result<Vec<Value>> {
        self.inner.query(query, bind_vars).await
    }
    async fn ensure_collection(&self, name: &str, collection_type: CollectionType) -> Result<()> {
        self.inner.ensure_collection(name, collection_type).await
    }
    async fn ensure_index(&self, collection: &str, index: &IndexDef) -> Result<()> {
        self.inner.ensure_index(collection, index).await
    }
    async fn list_indexes(&self, collection: &str) -> Result<Vec<IndexDef>> {
        self.inner.list_indexes(collection).await
    }
    async fn equality_index(
        &self,
        collection: &str,
        path: &[String],
        value: Option<&Value>,
    ) -> Result<Option<String>> {
        self.inner.equality_index(collection, path, value).await
    }
    async fn drop_collection(&self, name: &str) -> Result<()> {
        self.inner.drop_collection(name).await
    }
}
