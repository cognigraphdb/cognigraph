use async_trait::async_trait;
use std::collections::HashMap;

use crate::error::Result;
use crate::types::*;

/// The central storage abstraction for CogniGraph.
///
/// Any backend implements this trait
/// to provide graph storage and query capabilities. Accepted collection names,
/// keys, references, and caller-owned JSON strings retain their exact Unicode
/// contents. A backend may enforce its identifier grammar, but must not silently
/// normalize a reference to a different key. Text/evidence canonicalization is
/// an explicit caller operation, separate from backend metadata stamping.
#[async_trait]
pub trait GraphBackend: Send + Sync {
    /// Returns the backend name (e.g. "native").
    fn backend_name(&self) -> &str;

    /// Returns the query language accepted by `query()`.
    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::BackendNative(self.backend_name().to_string())
    }

    /// Whether `execute_batch` provides all-or-nothing transactional writes.
    ///
    /// Callers that require atomic replacement semantics must check this
    /// before performing any preparatory writes. Backends opt in explicitly;
    /// overriding `execute_batch` alone is not enough to claim the contract.
    fn supports_atomic_batches(&self) -> bool {
        false
    }

    /// Cheap connectivity/liveness probe. Remote and durable embedded
    /// backends should override this; a purely in-memory backend may keep the
    /// default.
    async fn ping(&self) -> Result<()> {
        Ok(())
    }

    // --- Document operations ---

    /// Insert a document into a collection, returning its assigned ID.
    /// A missing collection is materialized as a document collection before
    /// the insert is retried.
    async fn create_document(&self, collection: &str, doc: serde_json::Value)
    -> Result<DocumentId>;

    /// [`GraphBackend::create_document`], returning the document it stored, as
    /// a read returns it. The default reads it back, so what it returns can
    /// already be somebody else's version, or null when they deleted it; a
    /// store that commits in one step overrides this.
    async fn insert_document(
        &self,
        collection: &str,
        doc: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let id = self.create_document(collection, doc).await?;
        let stored = self.get_document(collection, &id.key).await?;
        Ok(stored.unwrap_or_default())
    }

    /// Retrieve a document by key. Returns None if not found.
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<serde_json::Value>>;

    /// Update a document (partial merge). Returns the updated document.
    async fn update_document(
        &self,
        collection: &str,
        key: &str,
        update: serde_json::Value,
    ) -> Result<serde_json::Value>;

    /// Replace a document entirely. Returns the new document.
    async fn replace_document(
        &self,
        collection: &str,
        key: &str,
        doc: serde_json::Value,
    ) -> Result<serde_json::Value>;

    /// Delete a document by key. Returns true if it existed.
    async fn delete_document(&self, collection: &str, key: &str) -> Result<bool>;

    /// List documents in a collection with optional limit and offset.
    /// `None` means unbounded; backends must not substitute an implicit cap.
    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<serde_json::Value>>;

    /// List documents projected to the given top-level fields (plus `_key`
    /// and `_id`, always included). This is an optimization hint: backends
    /// may return more fields than requested, never fewer. The default
    /// returns full documents.
    async fn list_documents_projected(
        &self,
        collection: &str,
        _fields: &[String],
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<serde_json::Value>> {
        self.list_documents(collection, limit, offset).await
    }

    /// List a projected page in ascending document-key order, strictly after
    /// `after_key`. Unlike offset pagination, a caller can resume this scan
    /// without making the backend walk every preceding row again. `_key` and
    /// `_id` are always included under the same projection contract as
    /// [`GraphBackend::list_documents_projected`].
    ///
    /// Backends with an ordered primary-key index should override this. The
    /// default is deliberately correctness-first: it projects the complete
    /// collection, validates and sorts its keys, then applies the cursor.
    async fn list_documents_after_key(
        &self,
        collection: &str,
        after_key: Option<&str>,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<serde_json::Value>> {
        let rows = self
            .list_documents_projected(collection, fields, None, None)
            .await?;
        let mut keyed = rows
            .into_iter()
            .map(|document| {
                let key = document
                    .get("_key")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        crate::error::CogniGraphError::BackendError(format!(
                            "backend `{}` returned a document without a string `_key`",
                            self.backend_name()
                        ))
                    })?
                    .to_string();
                Ok((key, document))
            })
            .collect::<Result<Vec<_>>>()?;
        keyed.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(keyed
            .into_iter()
            .filter(|(key, _)| after_key.is_none_or(|after| key.as_str() > after))
            .take(limit)
            .map(|(_, document)| document)
            .collect())
    }

    /// Filtered scan capability (filter pushdown): return the documents
    /// matching ALL `predicates`, in the backend's stable scan order, with
    /// `offset`/`limit` applied AFTER filtering. Predicate semantics are
    /// exactly `FieldPredicate::matches` — the caller (the CGQL executor)
    /// relies on that to push LIMIT through fully-pushed filters. Like
    /// projection, `fields` is an optimization contract: more fields than
    /// requested is fine, fewer is not; `None` means full documents. The
    /// default delegates to a full scan and filters here, so every backend
    /// is correct; backends override to avoid cloning non-matching rows.
    async fn list_documents_filtered(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<serde_json::Value>> {
        let rows = self.list_documents(collection, None, None).await?;
        let prepared = crate::types::PredicateSet::new(predicates);
        Ok(rows
            .into_iter()
            .filter(|doc| prepared.matches(doc))
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .map(|doc| match fields {
                Some(fields) => project_fields(&doc, fields),
                None => doc,
            })
            .collect())
    }

    /// Collection catalog: names, types, and counts. Default: unsupported —
    /// backends that can enumerate cheaply opt in (the console's collection
    /// browser is built on this).
    async fn list_collections(&self) -> Result<Vec<crate::types::CollectionInfo>> {
        Err(crate::error::CogniGraphError::BackendError(format!(
            "backend `{}` does not support collection listing",
            self.backend_name()
        )))
    }

    /// Full-database JSON snapshot (hot backup). The format is the
    /// `import_snapshot` payload: `{"collections": {name: {type, documents:
    /// {key: doc}}}}`. Default: unsupported — backends with their own
    /// durability story opt in.
    async fn export_snapshot(&self) -> Result<serde_json::Value> {
        Err(crate::error::CogniGraphError::BackendError(format!(
            "backend `{}` does not support snapshots",
            self.backend_name()
        )))
    }

    /// The same snapshot as `export_snapshot`, as consecutive pieces of its
    /// JSON text, for streaming it out. Default: the built snapshot, written
    /// one document at a time. A backend that can read a consistent view of
    /// its data without building it opts in to bound the memory an export
    /// takes and to keep writers from waiting while it is read.
    async fn export_snapshot_chunks(&self) -> Result<crate::snapshot::SnapshotChunks> {
        Ok(crate::snapshot::value_chunks(self.export_snapshot().await?))
    }

    /// `export_snapshot_chunks` without the documents `filter` leaves out.
    /// Default: the built snapshot, filtered, then written out. A wrapper
    /// forwards it; a backend that streams its export applies the filter
    /// while it writes.
    async fn export_snapshot_chunks_where(
        &self,
        filter: crate::snapshot::DocumentFilter,
    ) -> Result<crate::snapshot::SnapshotChunks> {
        let mut snapshot = self.export_snapshot().await?;
        filter.retain(&mut snapshot);
        Ok(crate::snapshot::value_chunks(snapshot))
    }

    /// Restore a snapshot produced by `export_snapshot`: creates collections
    /// and overwrites documents with matching keys (additive, not a wipe).
    async fn import_snapshot(&self, _data: &serde_json::Value) -> Result<()> {
        Err(crate::error::CogniGraphError::BackendError(format!(
            "backend `{}` does not support snapshots",
            self.backend_name()
        )))
    }

    // --- Edge operations ---

    /// Create an edge in an edge collection. A missing collection is
    /// materialized as an edge collection before the insert is retried.
    async fn create_edge(&self, collection: &str, edge: serde_json::Value) -> Result<DocumentId>;

    /// Upsert an edge (insert or update based on _from, _to, relation_type).
    /// A missing collection is materialized as an edge collection first.
    async fn upsert_edge(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation_type: &str,
        data: serde_json::Value,
    ) -> Result<serde_json::Value>;

    /// Get edges connected to a document.
    async fn get_edges(
        &self,
        collection: &str,
        vertex_id: &str,
        direction: Direction,
    ) -> Result<Vec<serde_json::Value>>;

    /// One page of the edges [`GraphBackend::get_edges`] returns, in `_key`
    /// order: the first `limit` edges whose key sorts after `after_key`
    /// (from the start when `None`), and whether more remain.
    ///
    /// Backends with an ordered adjacency index should override this so a
    /// page fetches only its own edges. The default is correctness-first: it
    /// reads every edge of the vertex, sorts by `_key`, then applies the
    /// cursor and the limit.
    async fn get_edges_page(
        &self,
        collection: &str,
        vertex_id: &str,
        direction: Direction,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<EdgePage> {
        let edges = self.get_edges(collection, vertex_id, direction).await?;
        let mut keyed = edges
            .into_iter()
            .map(|edge| {
                let key = edge
                    .get("_key")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        crate::error::CogniGraphError::BackendError(format!(
                            "backend `{}` returned an edge without a string `_key`",
                            self.backend_name()
                        ))
                    })?
                    .to_string();
                Ok((key, edge))
            })
            .collect::<Result<Vec<_>>>()?;
        keyed.sort_by(|left, right| left.0.cmp(&right.0));
        let after = |key: &str| after_key.is_none_or(|cursor| key > cursor);
        Ok(EdgePage::take(
            keyed
                .into_iter()
                .filter(|(key, _)| after(key))
                .map(|(_, edge)| edge),
            limit,
        ))
    }

    /// The keys, in order, of the edges that lead from one vertex to another in
    /// one relation: mostly one or none. [`Self::upsert_edge`] changes the
    /// first of them.
    async fn edge_keys(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation_type: &str,
    ) -> Result<Vec<String>> {
        let edges = self
            .get_edges(collection, from, Direction::Outbound)
            .await?;
        let mut keys: Vec<String> = edges
            .iter()
            .filter(|edge| {
                let text = |field: &str| edge.get(field).and_then(serde_json::Value::as_str);
                text("_to") == Some(to)
                    && text("relation_type").unwrap_or_default() == relation_type
            })
            .filter_map(|edge| Some(edge.get("_key")?.as_str()?.to_owned()))
            .collect();
        keys.sort();
        Ok(keys)
    }

    /// Execute a batch of writes atomically: either every operation
    /// applies or none does. Backends without transactional batches keep
    /// the default. Returns the resulting document per op (null for
    /// deletes), in input order.
    async fn execute_batch(&self, _ops: Vec<BatchOp>) -> Result<Vec<serde_json::Value>> {
        Err(crate::error::CogniGraphError::BackendError(format!(
            "backend `{}` does not support batch transactions",
            self.backend_name()
        )))
    }

    /// Observe existing keys before leaving the store for a long-running operation.
    /// Backends that cannot check this atomically must fail before external work.
    async fn watch_updates(&self, _collection: &str, _keys: Vec<String>) -> Result<UpdateWatch> {
        Err(crate::CogniGraphError::BackendError(
            "conditional updates unavailable".into(),
        ))
    }

    /// Merge one object per watched key in input order, in one transaction.
    /// Refuse all writes on a missing key (not found) or intervening write (conflict).
    async fn apply_updates(
        &self,
        _watch: UpdateWatch,
        _merges: Vec<serde_json::Value>,
    ) -> Result<Vec<serde_json::Value>> {
        Err(crate::CogniGraphError::BackendError(
            "conditional updates unavailable".into(),
        ))
    }

    /// Start noting who writes to `collection`, before reading what a later
    /// write will be computed from. A backend that answers this refuses the
    /// writes made inside [`WriteWatch::guard`] as described there, whichever
    /// of its methods they are made with, and notes every other write. One
    /// that cannot keeps this error, and a caller that needs the guard fails
    /// before it has written anything.
    async fn watch_writes(&self, _collection: &str) -> Result<WriteWatch> {
        Err(crate::CogniGraphError::BackendError(
            "conditional writes unavailable".into(),
        ))
    }

    // --- Graph traversal ---

    /// Traverse the graph from a starting vertex using the per-edge confidence
    /// and depth semantics documented by [`TraversalOpts`].
    async fn traverse(
        &self,
        start_vertex: &str,
        opts: &TraversalOpts,
    ) -> Result<Vec<TraversalPath>>;

    // --- Vector search ---

    /// Perform approximate nearest neighbor search on embeddings.
    async fn vector_search(
        &self,
        collection: &str,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>>;

    // --- Full-text search ---

    /// BM25 full-text search over string fields of a collection's documents.
    /// Backends without full-text support keep the default and callers must
    /// treat the error as a capability gap, not a failure.
    async fn text_search(
        &self,
        _collection: &str,
        _query: &str,
        _fields: &[String],
        _limit: usize,
    ) -> Result<Vec<SearchHit>> {
        Err(crate::error::CogniGraphError::BackendError(format!(
            "backend `{}` does not support full-text search",
            self.backend_name()
        )))
    }

    /// [`Self::text_search`] with the evidence the search found for the
    /// query, read from the same index as the hits. Backends that do not
    /// measure it return the hits with no coverage.
    async fn text_search_with_coverage(
        &self,
        collection: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<crate::types::TextSearchResult> {
        Ok(crate::types::TextSearchResult {
            hits: self.text_search(collection, query, fields, limit).await?,
            term_coverage: None,
        })
    }

    // --- Raw query ---

    /// Execute a query in the declared language with bind variables.
    async fn query(
        &self,
        query: &str,
        bind_vars: HashMap<String, serde_json::Value>,
    ) -> Result<Vec<serde_json::Value>>;

    // --- Schema management ---

    /// Ensure a collection exists, creating it if necessary.
    async fn ensure_collection(&self, name: &str, collection_type: CollectionType) -> Result<()>;

    /// Ensure an index exists on a collection.
    /// Ensure an index exists on a collection. A unique `persistent`/`hash`
    /// definition on a document collection becomes an enforced constraint:
    /// declaring it over existing duplicates fails with `UniqueViolation` and
    /// stores nothing; the same definition again is a success; a different
    /// definition under the same name is a `ValidationError`. Unique
    /// constraints on edge collections and index types other than
    /// persistent/hash are rejected; non-unique declarations are recorded
    /// for any collection and never enforced.
    async fn ensure_index(&self, collection: &str, index: &IndexDef) -> Result<()>;

    /// Index definitions recorded for a collection, names resolved.
    async fn list_indexes(&self, _collection: &str) -> Result<Vec<IndexDef>> {
        Ok(Vec::new())
    }

    /// The index `list_documents_filtered` can read instead of scanning when
    /// a predicate is `path == value`, or `path IN values` with a short list
    /// of such values: `"primary"` for `_key`, otherwise an
    /// index name from `list_indexes`. `value` is `None` when it is not yet
    /// known (EXPLAIN over a bind variable); the answer then covers the
    /// values the backend can look up. Results never depend on it — it
    /// describes the access path, nothing more. The default is a scan.
    async fn equality_index(
        &self,
        _collection: &str,
        _path: &[String],
        _value: Option<&serde_json::Value>,
    ) -> Result<Option<String>> {
        Ok(None)
    }

    /// The index `list_documents_filtered` reads for exactly this filter,
    /// `None` when it scans. `equality_index` says which index can answer a
    /// predicate; this one says which of them did, and whether an `IN` list
    /// was short enough to be looked up at all.
    async fn filter_index(
        &self,
        _collection: &str,
        _predicates: &[FieldPredicate],
    ) -> Result<Option<IndexLookup>> {
        Ok(None)
    }

    /// The index, if any, that keeps its documents in an order this filter and
    /// `sort` can be read in: with `==` on its first fields, then a range
    /// (`<`, `<=`, `>`, `>=`) on the next one, or the fields of the sort.
    /// `filter` holds the comparisons an index can look up ([`is_looked_up`]).
    /// Without a sort it is an index for a range. It describes what can be
    /// read, for EXPLAIN; whether it is depends on the values and the limit.
    async fn ordered_index(
        &self,
        _collection: &str,
        _filter: &[ComparedField],
        _sort: Option<&SortOrder>,
    ) -> Result<Option<OrderedIndex>> {
        Ok(None)
    }

    /// The first `limit` documents of `collection` that match `predicates`,
    /// in the order of `sort`, read through an index without reading the rest
    /// of the collection. `None` when no index keeps that order or a scan
    /// costs less: the caller then reads the collection and sorts it.
    /// Predicates and `fields` mean what they mean in
    /// [`GraphBackend::list_documents_filtered`].
    async fn list_documents_sorted(
        &self,
        _collection: &str,
        _predicates: &[FieldPredicate],
        _sort: &SortOrder,
        _fields: Option<&[String]>,
        _limit: usize,
    ) -> Result<Option<SortedDocuments>> {
        Ok(None)
    }

    /// The indexes from which each of `wanted` is known for the documents of
    /// `filter`, in the order of `wanted`; `None` when one of them is not.
    /// `filter` holds every comparison without its constant, those with a list
    /// among them. It describes what can be known, for EXPLAIN; whether
    /// it is depends on the constants ([`GraphBackend::summarize`]).
    async fn summary_indexes(
        &self,
        _collection: &str,
        _filter: &[ComparedField],
        _wanted: &[Summary],
    ) -> Result<Option<Vec<IndexLookup>>> {
        Ok(None)
    }

    /// Each of `wanted` over the documents of `collection` that match
    /// `predicates`, told from what the indexes hold and all for the same
    /// moment. The values are those a caller would find by reading the
    /// documents, which is what it does on `None`: when an index does not have
    /// one of them for exactly this filter, or there is no such collection.
    async fn summarize(
        &self,
        _collection: &str,
        _predicates: &[FieldPredicate],
        _wanted: &[Summary],
    ) -> Result<Option<Vec<Summarized>>> {
        Ok(None)
    }

    /// How many documents a collection holds, when the backend knows without
    /// reading them. CGQL uses it to decide whether a join is worth
    /// narrowing to the values its outer rows have; without it none is.
    async fn document_count(&self, _collection: &str) -> Result<Option<usize>> {
        Ok(None)
    }

    /// Whether the named index answers filters at all (the index
    /// listing's `used_for_reads`). It describes the access path only;
    /// results never depend on it. The default is a backend that reads none.
    async fn index_answers_equality(&self, _collection: &str, _name: &str) -> Result<bool> {
        Ok(false)
    }

    /// Drop an index by name; `Ok(false)` when it did not exist.
    async fn drop_index(&self, _collection: &str, _name: &str) -> Result<bool> {
        Err(crate::error::CogniGraphError::BackendError(format!(
            "{} does not support index management",
            self.backend_name()
        )))
    }

    /// Drop a collection if it exists.
    async fn drop_collection(&self, name: &str) -> Result<()>;
}
