//! A store double for tests: the Native backend, except that reads of the
//! collections it is told to fail return a connection error.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use cognigraph_core::{
    CogniGraphError, CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend, IndexDef,
    QueryLanguage, Result, SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::Value;

#[derive(Default)]
pub(crate) struct FaultyBackend {
    pub inner: NativeBackend,
    /// Collections whose list reads fail.
    failing_lists: Mutex<HashSet<String>>,
    /// Collections whose single-document reads fail.
    failing_gets: Mutex<HashSet<String>>,
}

impl FaultyBackend {
    pub(crate) fn new(inner: NativeBackend) -> Self {
        Self {
            inner,
            ..Self::default()
        }
    }

    // Only the Enterprise neuron routes list through a failing store.
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub(crate) fn fail_lists(&self, collection: &str) {
        self.failing_lists.lock().unwrap().insert(collection.into());
    }

    pub(crate) fn fail_gets(&self, collection: &str) {
        self.failing_gets.lock().unwrap().insert(collection.into());
    }

    fn check(&self, failing: &Mutex<HashSet<String>>, collection: &str) -> Result<()> {
        if failing.lock().unwrap().contains(collection) {
            return Err(CogniGraphError::ConnectionError(format!(
                "synthetic outage reading `{collection}`"
            )));
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl GraphBackend for FaultyBackend {
    fn backend_name(&self) -> &str {
        "faulty"
    }
    fn query_language(&self) -> QueryLanguage {
        self.inner.query_language()
    }
    async fn create_document(&self, c: &str, doc: Value) -> Result<DocumentId> {
        self.inner.create_document(c, doc).await
    }
    async fn get_document(&self, c: &str, key: &str) -> Result<Option<Value>> {
        self.check(&self.failing_gets, c)?;
        self.inner.get_document(c, key).await
    }
    async fn update_document(&self, c: &str, key: &str, merge: Value) -> Result<Value> {
        self.inner.update_document(c, key, merge).await
    }
    async fn replace_document(&self, c: &str, key: &str, doc: Value) -> Result<Value> {
        self.inner.replace_document(c, key, doc).await
    }
    async fn delete_document(&self, c: &str, key: &str) -> Result<bool> {
        self.inner.delete_document(c, key).await
    }
    async fn list_documents(
        &self,
        c: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.check(&self.failing_lists, c)?;
        self.inner.list_documents(c, limit, offset).await
    }
    async fn list_documents_projected(
        &self,
        c: &str,
        fields: &[String],
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.check(&self.failing_lists, c)?;
        self.inner
            .list_documents_projected(c, fields, limit, offset)
            .await
    }
    async fn list_documents_filtered(
        &self,
        c: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.check(&self.failing_lists, c)?;
        self.inner
            .list_documents_filtered(c, predicates, fields, limit, offset)
            .await
    }
    async fn create_edge(&self, c: &str, edge: Value) -> Result<DocumentId> {
        self.inner.create_edge(c, edge).await
    }
    async fn upsert_edge(
        &self,
        c: &str,
        from: &str,
        to: &str,
        relation: &str,
        data: Value,
    ) -> Result<Value> {
        self.inner.upsert_edge(c, from, to, relation, data).await
    }
    async fn get_edges(&self, c: &str, vertex: &str, direction: Direction) -> Result<Vec<Value>> {
        self.inner.get_edges(c, vertex, direction).await
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        self.inner.traverse(start, opts).await
    }
    async fn vector_search(
        &self,
        c: &str,
        vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.inner.vector_search(c, vector, opts).await
    }
    async fn text_search(
        &self,
        c: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.inner.text_search(c, query, fields, limit).await
    }
    async fn query(&self, query: &str, binds: HashMap<String, Value>) -> Result<Vec<Value>> {
        self.inner.query(query, binds).await
    }
    async fn ensure_collection(&self, c: &str, kind: CollectionType) -> Result<()> {
        self.inner.ensure_collection(c, kind).await
    }
    async fn ensure_index(&self, c: &str, index: &IndexDef) -> Result<()> {
        self.inner.ensure_index(c, index).await
    }
    async fn drop_collection(&self, c: &str) -> Result<()> {
        self.inner.drop_collection(c).await
    }
}
