//! A store double that forwards to the Native backend and counts, per
//! collection, the documents and serialized bytes it hands back to readers
//! and accepts from writers, and the whole-collection reads: listings, and
//! filtered reads that no equality index answers.

use std::collections::HashMap;
use std::sync::Mutex;

use cognigraph_core::{
    BatchOp, CollectionInfo, CollectionType, ComparedField, Direction, DocumentId, FieldPredicate,
    GraphBackend, IndexDef, IndexLookup, OrderedIndex, QueryLanguage, Result, SearchHit, SortOrder,
    SortedDocuments, Summarized, Summary, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::Value;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Traffic {
    pub documents: usize,
    pub bytes: usize,
}

#[derive(Default)]
pub(crate) struct CountingBackend {
    pub inner: NativeBackend,
    reads: Mutex<HashMap<String, Traffic>>,
    writes: Mutex<HashMap<String, Vec<usize>>>,
    scans: Mutex<HashMap<String, usize>>,
}

fn size(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

impl CountingBackend {
    pub(crate) fn reads(&self, collection: &str) -> Traffic {
        self.reads
            .lock()
            .unwrap()
            .get(collection)
            .copied()
            .unwrap_or_default()
    }

    /// Serialized size of every document written to `collection`, in order.
    pub(crate) fn writes(&self, collection: &str) -> Vec<usize> {
        self.writes
            .lock()
            .unwrap()
            .get(collection)
            .cloned()
            .unwrap_or_default()
    }

    /// Listings of `collection` and filtered reads no equality index answered.
    pub(crate) fn scans(&self, collection: &str) -> usize {
        self.scans
            .lock()
            .unwrap()
            .get(collection)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn reset(&self) {
        self.reads.lock().unwrap().clear();
        self.writes.lock().unwrap().clear();
        self.scans.lock().unwrap().clear();
    }

    fn scanned(&self, collection: &str) {
        *self
            .scans
            .lock()
            .unwrap()
            .entry(collection.into())
            .or_default() += 1;
    }

    fn read(&self, collection: &str, documents: &[Value]) {
        let mut reads = self.reads.lock().unwrap();
        let entry = reads.entry(collection.into()).or_default();
        entry.documents += documents.len();
        entry.bytes += documents.iter().map(size).sum::<usize>();
    }

    fn wrote(&self, collection: &str, document: &Value) {
        self.writes
            .lock()
            .unwrap()
            .entry(collection.into())
            .or_default()
            .push(size(document));
    }
}

#[async_trait::async_trait]
impl GraphBackend for CountingBackend {
    fn backend_name(&self) -> &str {
        self.inner.backend_name()
    }
    fn query_language(&self) -> QueryLanguage {
        self.inner.query_language()
    }
    fn supports_atomic_batches(&self) -> bool {
        self.inner.supports_atomic_batches()
    }
    async fn execute_batch(&self, ops: Vec<BatchOp>) -> Result<Vec<Value>> {
        self.inner.execute_batch(ops).await
    }
    async fn list_collections(&self) -> Result<Vec<CollectionInfo>> {
        self.inner.list_collections().await
    }
    async fn export_snapshot(&self) -> Result<Value> {
        self.inner.export_snapshot().await
    }
    async fn import_snapshot(&self, data: &Value) -> Result<()> {
        self.inner.import_snapshot(data).await
    }
    async fn list_indexes(&self, c: &str) -> Result<Vec<IndexDef>> {
        self.inner.list_indexes(c).await
    }
    async fn equality_index(
        &self,
        c: &str,
        path: &[String],
        value: Option<&Value>,
    ) -> Result<Option<String>> {
        self.inner.equality_index(c, path, value).await
    }
    async fn filter_index(
        &self,
        c: &str,
        predicates: &[FieldPredicate],
    ) -> Result<Option<IndexLookup>> {
        self.inner.filter_index(c, predicates).await
    }
    async fn ordered_index(
        &self,
        c: &str,
        filter: &[ComparedField],
        sort: Option<&SortOrder>,
    ) -> Result<Option<OrderedIndex>> {
        self.inner.ordered_index(c, filter, sort).await
    }
    async fn list_documents_sorted(
        &self,
        c: &str,
        predicates: &[FieldPredicate],
        sort: &SortOrder,
        fields: Option<&[String]>,
        limit: usize,
    ) -> Result<Option<SortedDocuments>> {
        let found = self
            .inner
            .list_documents_sorted(c, predicates, sort, fields, limit)
            .await?;
        if let Some(found) = &found {
            self.read(c, &found.documents);
        }
        Ok(found)
    }
    async fn summary_indexes(
        &self,
        c: &str,
        filter: &[ComparedField],
        wanted: &[Summary],
    ) -> Result<Option<Vec<IndexLookup>>> {
        self.inner.summary_indexes(c, filter, wanted).await
    }
    async fn summarize(
        &self,
        c: &str,
        predicates: &[FieldPredicate],
        wanted: &[Summary],
    ) -> Result<Option<Vec<Summarized>>> {
        self.inner.summarize(c, predicates, wanted).await
    }
    async fn document_count(&self, c: &str) -> Result<Option<usize>> {
        self.inner.document_count(c).await
    }
    async fn create_document(&self, c: &str, doc: Value) -> Result<DocumentId> {
        self.wrote(c, &doc);
        self.inner.create_document(c, doc).await
    }
    async fn get_document(&self, c: &str, key: &str) -> Result<Option<Value>> {
        let document = self.inner.get_document(c, key).await?;
        if let Some(document) = &document {
            self.read(c, std::slice::from_ref(document));
        }
        Ok(document)
    }
    async fn update_document(&self, c: &str, key: &str, merge: Value) -> Result<Value> {
        self.wrote(c, &merge);
        self.inner.update_document(c, key, merge).await
    }
    async fn replace_document(&self, c: &str, key: &str, doc: Value) -> Result<Value> {
        self.wrote(c, &doc);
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
        self.scanned(c);
        let rows = self.inner.list_documents(c, limit, offset).await?;
        self.read(c, &rows);
        Ok(rows)
    }
    async fn list_documents_projected(
        &self,
        c: &str,
        fields: &[String],
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.scanned(c);
        let rows = self
            .inner
            .list_documents_projected(c, fields, limit, offset)
            .await?;
        self.read(c, &rows);
        Ok(rows)
    }
    async fn list_documents_after_key(
        &self,
        c: &str,
        after_key: Option<&str>,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<Value>> {
        let rows = self
            .inner
            .list_documents_after_key(c, after_key, fields, limit)
            .await?;
        self.read(c, &rows);
        Ok(rows)
    }
    async fn list_documents_filtered(
        &self,
        c: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        if self.inner.filter_index(c, predicates).await?.is_none() {
            self.scanned(c);
        }
        let rows = self
            .inner
            .list_documents_filtered(c, predicates, fields, limit, offset)
            .await?;
        self.read(c, &rows);
        Ok(rows)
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
    async fn text_search_with_coverage(
        &self,
        c: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<cognigraph_core::TextSearchResult> {
        self.inner
            .text_search_with_coverage(c, query, fields, limit)
            .await
    }
    async fn query(
        &self,
        query: &str,
        binds: std::collections::HashMap<String, Value>,
    ) -> Result<Vec<Value>> {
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
