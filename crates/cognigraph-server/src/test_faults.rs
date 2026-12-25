//! A store double for tests: the Native backend, except that reads of the
//! collections it is told to fail return a connection error, text searches
//! fail when told to, vector searches of the collections it is told to fail
//! return a connection error, writes to the collections it is told to fail return a
//! connection error, and a document can be slipped in just before the next
//! batch, the way a concurrent request would land it.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionInfo, CollectionType, Direction, DocumentId,
    FieldPredicate, GraphBackend, IndexDef, QueryLanguage, Result, SearchHit, TraversalOpts,
    TraversalPath, VectorSearchOpts,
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
    /// Collections whose reads take this long, on the thread that reads.
    slow_reads: Mutex<HashMap<String, Duration>>,
    /// Collections whose document creates, deletes and batch writes fail.
    failing_writes: Mutex<HashSet<String>>,
    /// Collections whose single-document reads panic.
    panicking_gets: Mutex<HashSet<String>>,
    /// Every text search fails.
    failing_searches: AtomicBool,
    /// Collections whose vector searches fail.
    failing_vector_searches: Mutex<HashSet<String>>,
    /// A document inserted into the store just before the next batch runs.
    before_next_batch: Mutex<Option<(String, Value)>>,
    /// A document the next snapshot import stores besides its own.
    with_next_import: Mutex<Option<(String, Value)>>,
    /// A merge applied to a document right after the next read of it returns,
    /// the way a concurrent request would land between two steps.
    merge_after_next_get: Mutex<Option<(String, String, Value)>>,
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

    pub(crate) fn slow_reads(&self, collection: &str, time: Duration) {
        let mut slow = self.slow_reads.lock().unwrap();
        slow.insert(collection.into(), time);
    }

    fn read_slowly(&self, collection: &str) {
        let time = self.slow_reads.lock().unwrap().get(collection).copied();
        if let Some(time) = time {
            std::thread::sleep(time);
        }
    }

    pub(crate) fn fail_gets(&self, collection: &str) {
        self.failing_gets.lock().unwrap().insert(collection.into());
    }

    // Only the Enterprise job tests lift an outage of single reads.
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub(crate) fn restore_gets(&self, collection: &str) {
        self.failing_gets.lock().unwrap().remove(collection);
    }

    // Only the Enterprise job tests need a store that panics.
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub(crate) fn panic_gets(&self, collection: &str, panics: bool) {
        let mut panicking = self.panicking_gets.lock().unwrap();
        if panics {
            panicking.insert(collection.into());
        } else {
            panicking.remove(collection);
        }
    }

    // Only the Enterprise construction routes write a ledger or search chunks.
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub(crate) fn fail_writes(&self, collection: &str) {
        self.failing_writes
            .lock()
            .unwrap()
            .insert(collection.into());
    }

    // Only the Enterprise construction routes write a ledger or search chunks.
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub(crate) fn fail_searches(&self) {
        self.failing_searches.store(true, Ordering::SeqCst);
    }

    // Only the Enterprise construction routes write a ledger or search chunks.
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub(crate) fn insert_before_next_batch(&self, collection: &str, doc: Value) {
        *self.before_next_batch.lock().unwrap() = Some((collection.into(), doc));
    }

    // Only the Enterprise import route checks records after the commit.
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub(crate) fn insert_with_next_import(&self, collection: &str, doc: Value) {
        *self.with_next_import.lock().unwrap() = Some((collection.into(), doc));
    }

    /// Merge `merge` into `collection/key` right after the next read of it.
    pub(crate) fn merge_after_next_get(&self, collection: &str, key: &str, merge: Value) {
        *self.merge_after_next_get.lock().unwrap() = Some((collection.into(), key.into(), merge));
    }

    /// Vector searches of `collection` fail until restored.
    pub(crate) fn fail_vector_searches(&self, collection: &str) {
        self.failing_vector_searches
            .lock()
            .unwrap()
            .insert(collection.into());
    }

    pub(crate) fn restore_vector_searches(&self, collection: &str) {
        self.failing_vector_searches
            .lock()
            .unwrap()
            .remove(collection);
    }

    // Only the Enterprise job-retry recovery tests lift an outage they set.
    #[cfg_attr(not(feature = "enterprise"), allow(dead_code))]
    pub(crate) fn restore_writes(&self, collection: &str) {
        self.failing_writes.lock().unwrap().remove(collection);
    }

    fn check_write(&self, collection: &str) -> Result<()> {
        if self.failing_writes.lock().unwrap().contains(collection) {
            return Err(CogniGraphError::ConnectionError(format!(
                "synthetic outage writing `{collection}`"
            )));
        }
        Ok(())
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
        self.check_write(c)?;
        self.inner.create_document(c, doc).await
    }
    async fn get_document(&self, c: &str, key: &str) -> Result<Option<Value>> {
        let panics = self.panicking_gets.lock().unwrap().contains(c);
        assert!(!panics, "synthetic store panic reading `{c}`");
        self.check(&self.failing_gets, c)?;
        self.read_slowly(c);
        let doc = self.inner.get_document(c, key).await?;
        let pending = self
            .merge_after_next_get
            .lock()
            .unwrap()
            .take_if(|(collection, target, _)| collection.as_str() == c && target.as_str() == key);
        if let Some((_, _, merge)) = pending {
            self.inner.update_document(c, key, merge).await?;
        }
        Ok(doc)
    }
    async fn update_document(&self, c: &str, key: &str, merge: Value) -> Result<Value> {
        self.inner.update_document(c, key, merge).await
    }
    async fn watch_updates(
        &self,
        c: &str,
        keys: Vec<String>,
    ) -> Result<cognigraph_core::UpdateWatch> {
        self.inner.watch_updates(c, keys).await
    }
    async fn apply_updates(
        &self,
        watch: cognigraph_core::UpdateWatch,
        merges: Vec<Value>,
    ) -> Result<Vec<Value>> {
        self.inner.apply_updates(watch, merges).await
    }
    async fn watch_writes(&self, c: &str) -> Result<cognigraph_core::WriteWatch> {
        self.inner.watch_writes(c).await
    }
    async fn replace_document(&self, c: &str, key: &str, doc: Value) -> Result<Value> {
        self.inner.replace_document(c, key, doc).await
    }
    async fn delete_document(&self, c: &str, key: &str) -> Result<bool> {
        self.check_write(c)?;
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
        self.read_slowly(c);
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
        self.check(&self.failing_vector_searches, c)?;
        self.inner.vector_search(c, vector, opts).await
    }
    async fn text_search(
        &self,
        c: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        if self.failing_searches.load(Ordering::SeqCst) {
            return Err(CogniGraphError::ConnectionError(format!(
                "synthetic outage searching `{c}`"
            )));
        }
        self.inner.text_search(c, query, fields, limit).await
    }
    async fn text_search_with_coverage(
        &self,
        c: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<cognigraph_core::TextSearchResult> {
        if self.failing_searches.load(Ordering::SeqCst) {
            return Err(CogniGraphError::ConnectionError(format!(
                "synthetic outage searching `{c}`"
            )));
        }
        self.inner
            .text_search_with_coverage(c, query, fields, limit)
            .await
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
    async fn list_collections(&self) -> Result<Vec<CollectionInfo>> {
        self.inner.list_collections().await
    }
    fn supports_atomic_batches(&self) -> bool {
        self.inner.supports_atomic_batches()
    }
    async fn import_snapshot(&self, data: &Value) -> Result<()> {
        self.inner.import_snapshot(data).await?;
        let planted = self.with_next_import.lock().unwrap().take();
        if let Some((collection, doc)) = planted {
            self.inner.create_document(&collection, doc).await?;
        }
        Ok(())
    }
    async fn execute_batch(&self, ops: Vec<BatchOp>) -> Result<Vec<Value>> {
        for op in &ops {
            let (BatchOp::Insert { collection, .. }
            | BatchOp::Update { collection, .. }
            | BatchOp::Replace { collection, .. }
            | BatchOp::Delete { collection, .. }
            | BatchOp::Upsert { collection, .. }
            | BatchOp::PutEdge { collection, .. }) = op;
            self.check_write(collection)?;
        }
        let pending = self.before_next_batch.lock().unwrap().take();
        if let Some((collection, doc)) = pending {
            self.inner.create_document(&collection, doc).await?;
        }
        self.inner.execute_batch(ops).await
    }
}
