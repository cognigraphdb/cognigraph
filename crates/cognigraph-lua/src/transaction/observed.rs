//! The store as a transaction reads it: every read is noted, so that the
//! commit can tell whether any of it has changed since.

use std::collections::HashMap;

use async_trait::async_trait;
use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionInfo, CollectionType, ComparedField, Direction, DocumentId,
    EdgePage, FieldPredicate, GraphBackend, IndexDef, IndexLookup, OrderedIndex, QueryLanguage,
    Result, SearchHit, SortOrder, SortedDocuments, Summarized, Summary, TextSearchResult,
    TraversalOpts, TraversalPath, VectorSearchOpts,
};
use serde_json::Value;

use super::Transaction;

/// A read that depends on a whole collection notes all of it, one of a
/// document only its key. What the transaction has written itself is not in
/// the store yet: a document is answered as it was written, and any other
/// read that would miss it is refused.
///
/// What only describes the access path, such as an index to read, is passed
/// on as it is: no result depends on it. Nothing writes through here.
impl Transaction {
    pub(super) async fn watch(&self, collection: &str) -> Result<()> {
        if !self.reads.watches(collection) {
            let watch = self.store.watch_writes(collection).await?;
            self.reads.watch(collection, watch);
        }
        self.room()
    }

    pub(super) fn note_key(&self, collection: &str, key: &str) -> Result<()> {
        self.reads.note_key(collection, key);
        self.room()
    }

    pub(super) fn note_collection(&self, collection: &str) -> Result<()> {
        self.reads.note_collection(collection);
        self.room()
    }

    /// Ends the read when there is no memory left for its notes. The script
    /// is told by whoever [asks](Self::is_full) after it.
    fn room(&self) -> Result<()> {
        if self.is_full() {
            return Err(CogniGraphError::BackendError(
                "the transaction holds more than the script may".into(),
            ));
        }
        Ok(())
    }

    /// Before a read that any write to the collection could change.
    async fn read_all(&self, collection: &str) -> Result<()> {
        if self.kept().touches(collection) {
            return Err(unseen(collection));
        }
        self.watch(collection).await?;
        self.note_collection(collection)
    }

    /// Notes the vertices of `paths`. `false` when one is of a collection that
    /// was not watched while the paths were read: they have to be read again.
    async fn note_vertices(&self, start: &str, paths: &[TraversalPath]) -> Result<bool> {
        let vertices = paths.iter().flat_map(|path| &path.vertices);
        let ids = vertices.filter_map(|vertex| vertex.get("_id")?.as_str());
        let mut watched = true;
        for (collection, key) in ids.chain([start]).filter_map(|id| id.split_once('/')) {
            if !self.reads.watches(collection) {
                self.watch(collection).await?;
                watched = false;
            }
            if self.kept().document(collection, key).is_some() {
                return Err(unseen(collection));
            }
            self.note_key(collection, key)?;
        }
        Ok(watched)
    }
}

fn unseen(collection: &str) -> CogniGraphError {
    CogniGraphError::ValidationError(format!(
        "the transaction has written to `{collection}`, and this read would not see it: read \
         before the first write to the collection, or read single documents with \
         graph.get_document"
    ))
}

fn unavailable(what: &str) -> CogniGraphError {
    CogniGraphError::ValidationError(format!("{what} is not available inside graph.transaction"))
}

#[async_trait]
impl GraphBackend for Transaction {
    fn backend_name(&self) -> &str {
        self.store.backend_name()
    }

    fn query_language(&self) -> QueryLanguage {
        self.store.query_language()
    }

    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        if let Some(written) = self.kept().document(collection, key) {
            return Ok(written.clone());
        }
        self.watch(collection).await?;
        self.note_key(collection, key)?;
        self.store.get_document(collection, key).await
    }

    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.read_all(collection).await?;
        self.store.list_documents(collection, limit, offset).await
    }

    async fn list_documents_projected(
        &self,
        collection: &str,
        fields: &[String],
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.read_all(collection).await?;
        self.store
            .list_documents_projected(collection, fields, limit, offset)
            .await
    }

    async fn list_documents_after_key(
        &self,
        collection: &str,
        after_key: Option<&str>,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<Value>> {
        self.read_all(collection).await?;
        self.store
            .list_documents_after_key(collection, after_key, fields, limit)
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
        self.read_all(collection).await?;
        self.store
            .list_documents_filtered(collection, predicates, fields, limit, offset)
            .await
    }

    async fn list_documents_sorted(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        sort: &SortOrder,
        fields: Option<&[String]>,
        limit: usize,
    ) -> Result<Option<SortedDocuments>> {
        self.read_all(collection).await?;
        self.store
            .list_documents_sorted(collection, predicates, sort, fields, limit)
            .await
    }

    async fn summarize(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        wanted: &[Summary],
    ) -> Result<Option<Vec<Summarized>>> {
        self.read_all(collection).await?;
        self.store.summarize(collection, predicates, wanted).await
    }

    async fn list_collections(&self) -> Result<Vec<CollectionInfo>> {
        self.store.list_collections().await
    }

    async fn get_edges(
        &self,
        collection: &str,
        vertex_id: &str,
        direction: Direction,
    ) -> Result<Vec<Value>> {
        self.read_all(collection).await?;
        self.store.get_edges(collection, vertex_id, direction).await
    }

    async fn get_edges_page(
        &self,
        collection: &str,
        vertex_id: &str,
        direction: Direction,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<EdgePage> {
        self.read_all(collection).await?;
        self.store
            .get_edges_page(collection, vertex_id, direction, after_key, limit)
            .await
    }

    async fn traverse(
        &self,
        start_vertex: &str,
        opts: &TraversalOpts,
    ) -> Result<Vec<TraversalPath>> {
        for source in &opts.edges {
            self.read_all(&source.collection).await?;
        }
        // Which collections the vertices are in is known only afterwards, and
        // each round adds at least one of them.
        loop {
            let paths = self.store.traverse(start_vertex, opts).await?;
            if self.note_vertices(start_vertex, &paths).await? {
                return Ok(paths);
            }
        }
    }

    async fn vector_search(
        &self,
        collection: &str,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.read_all(collection).await?;
        self.store
            .vector_search(collection, query_vector, opts)
            .await
    }

    async fn text_search(
        &self,
        collection: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.read_all(collection).await?;
        self.store
            .text_search(collection, query, fields, limit)
            .await
    }

    async fn text_search_with_coverage(
        &self,
        collection: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<TextSearchResult> {
        self.read_all(collection).await?;
        self.store
            .text_search_with_coverage(collection, query, fields, limit)
            .await
    }

    async fn list_indexes(&self, collection: &str) -> Result<Vec<IndexDef>> {
        self.store.list_indexes(collection).await
    }

    async fn equality_index(
        &self,
        collection: &str,
        path: &[String],
        value: Option<&Value>,
    ) -> Result<Option<String>> {
        self.store.equality_index(collection, path, value).await
    }

    async fn filter_index(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
    ) -> Result<Option<IndexLookup>> {
        self.store.filter_index(collection, predicates).await
    }

    async fn ordered_index(
        &self,
        collection: &str,
        filter: &[ComparedField],
        sort: Option<&SortOrder>,
    ) -> Result<Option<OrderedIndex>> {
        self.store.ordered_index(collection, filter, sort).await
    }

    async fn summary_indexes(
        &self,
        collection: &str,
        filter: &[ComparedField],
        wanted: &[Summary],
    ) -> Result<Option<Vec<IndexLookup>>> {
        self.store.summary_indexes(collection, filter, wanted).await
    }

    async fn document_count(&self, collection: &str) -> Result<Option<usize>> {
        self.store.document_count(collection).await
    }

    async fn index_answers_equality(&self, collection: &str, name: &str) -> Result<bool> {
        self.store.index_answers_equality(collection, name).await
    }

    async fn query(&self, _: &str, _: HashMap<String, Value>) -> Result<Vec<Value>> {
        Err(unavailable("an opaque query"))
    }

    async fn create_document(&self, _: &str, _: Value) -> Result<DocumentId> {
        Err(unavailable("a direct write"))
    }

    async fn update_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        Err(unavailable("a direct write"))
    }

    async fn replace_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        Err(unavailable("a direct write"))
    }

    async fn delete_document(&self, _: &str, _: &str) -> Result<bool> {
        Err(unavailable("a direct write"))
    }

    async fn create_edge(&self, _: &str, _: Value) -> Result<DocumentId> {
        Err(unavailable("a direct write"))
    }

    async fn upsert_edge(&self, _: &str, _: &str, _: &str, _: &str, _: Value) -> Result<Value> {
        Err(unavailable("a direct write"))
    }

    async fn execute_batch(&self, _: Vec<BatchOp>) -> Result<Vec<Value>> {
        Err(unavailable("a direct write"))
    }

    async fn ensure_collection(&self, _: &str, _: CollectionType) -> Result<()> {
        Err(unavailable("a direct write"))
    }

    async fn ensure_index(&self, _: &str, _: &IndexDef) -> Result<()> {
        Err(unavailable("a direct write"))
    }

    async fn drop_collection(&self, _: &str) -> Result<()> {
        Err(unavailable("a direct write"))
    }
}
