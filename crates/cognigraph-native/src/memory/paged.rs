use std::sync::Arc;

use lru::LruCache;

use cognigraph_core::{Result, SearchHit, TextSearchResult, TraversalOpts, TraversalPath};
use serde_json::{Value, json};

use crate::text_index::TextIndex;

use super::{NativeBackend, VectorMode};

/// Bytes-bounded LRU cache for paged mode. Recency is kept by `LruCache`, so
/// a hit, an overwrite and a removal cost the same however many documents
/// are cached; entries are shared, so a hit's copy is made by the caller,
/// outside the cache's mutex.
pub(super) struct DocCache {
    entries: LruCache<String, (Arc<Value>, usize)>,
    bytes: usize,
    cap: usize,
}

/// `{collection}\0{key}`: the store's own composite key, so names cannot
/// collide.
fn entry_key(collection: &str, key: &str) -> String {
    let mut entry = String::with_capacity(collection.len() + key.len() + 1);
    entry.push_str(collection);
    entry.push('\0');
    entry.push_str(key);
    entry
}

impl DocCache {
    pub(super) fn new(cap: usize) -> Self {
        Self {
            entries: LruCache::unbounded(),
            bytes: 0,
            cap,
        }
    }

    fn get(&mut self, collection: &str, key: &str) -> Option<Arc<Value>> {
        self.entries
            .get(entry_key(collection, key).as_str())
            .map(|(value, _)| Arc::clone(value))
    }

    /// Insert or overwrite as the most recently used entry, then evict the
    /// least recently used until the cache fits. An entry larger than the
    /// whole cache is not kept and evicts nothing.
    fn put(&mut self, collection: &str, key: &str, value: Value, size: usize) {
        self.remove(collection, key);
        if size > self.cap {
            return;
        }
        self.entries
            .put(entry_key(collection, key), (Arc::new(value), size));
        self.bytes += size;
        while self.bytes > self.cap {
            let Some((_, (_, size))) = self.entries.pop_lru() else {
                break;
            };
            self.bytes -= size;
        }
    }

    fn remove(&mut self, collection: &str, key: &str) {
        if let Some((_, size)) = self.entries.pop(entry_key(collection, key).as_str()) {
            self.bytes -= size;
        }
    }

    fn remove_collection(&mut self, collection: &str) {
        let prefix = entry_key(collection, "");
        let doomed: Vec<String> = self
            .entries
            .iter()
            .filter(|(entry, _)| entry.starts_with(&prefix))
            .map(|(entry, _)| entry.clone())
            .collect();
        for entry in doomed {
            if let Some((_, size)) = self.entries.pop(entry.as_str()) {
                self.bytes -= size;
            }
        }
    }

    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

impl NativeBackend {
    pub(super) fn text_search_paged(
        &self,
        collection_name: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<TextSearchResult> {
        let store = self.require_store()?;
        let version = store.collection_revision(collection_name)?.to_string();
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::TextRevision);
        let cache_key =
            crate::text_index::index_identity(Some(store.database_id()), collection_name, fields);
        let db_path = self.db_path.as_ref().expect("paged backend has a path");
        let dir = crate::derivative::derivative_path(db_path, &cache_key, "tantivy");
        // The revision read above may predate a write whose index another
        // search has since built; inside the build gate the revision is read
        // again, and a build stamps its index with the revision of the
        // snapshot it scanned, so the stamp never names older data.
        let index = self.current_text_index(
            &cache_key,
            &version,
            fields,
            Some(&dir),
            || Ok(store.collection_revision(collection_name)?.to_string()),
            || {
                TextIndex::build_from_rows(fields, |add| {
                    let revision =
                        store.for_each_document(collection_name, |key, doc| add(&key, &doc))?;
                    Ok(revision.to_string())
                })
            },
        )?;
        // A hit deleted since the index was built is skipped; one that
        // exists and cannot be read fails the search.
        let mut hits = Vec::new();
        for (score, key) in index.search(query, limit)? {
            if hits.len() == limit {
                break;
            }
            if let Some(document) = self.fetch_paged(collection_name, &key)? {
                hits.push(SearchHit {
                    document,
                    score,
                    source: Some("text".into()),
                });
            }
        }
        Ok(TextSearchResult {
            hits,
            term_coverage: Some(index.term_coverage(query)),
        })
    }

    /// Paged traversal: adjacency built from a redb scan (stamped per edge
    /// collection), vertex/edge documents resolved through the LRU cache.
    pub(super) fn traverse_paged(
        &self,
        start_vertex: &str,
        opts: &TraversalOpts,
    ) -> Result<Vec<TraversalPath>> {
        let index = self.adjacency_index(&opts.edge_collection)?;
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::TraversalEdges);
        let source = PagedSource {
            backend: self,
            index: &index,
            opts,
        };
        super::traversal::walk(&source, start_vertex, opts)
    }

    /// Read one document in paged mode: LRU cache, then redb (embedding
    /// stripped — paged implies sidecar).
    pub(super) fn fetch_paged(&self, collection_name: &str, key: &str) -> Result<Option<Value>> {
        // Keep catalog validation, the redb snapshot, and any cache fill in
        // one read section. Writers retain the exclusive lock through cache
        // and sidecar publication, so old fills cannot outlive writes/drops.
        let state = self.read_state()?;
        if !state
            .keys
            .get(collection_name)
            .is_some_and(|keys| keys.contains(key))
        {
            return Ok(None);
        }
        // The hit is a shared entry; its copy is made after the cache's
        // mutex is released.
        let hit = self
            .doc_cache
            .as_ref()
            .and_then(|cache| cache.lock().ok()?.get(collection_name, key));
        if let Some(doc) = hit {
            return Ok(Some((*doc).clone()));
        }
        let Some(doc) = self
            .require_store()?
            .get_document_raw(collection_name, key)?
        else {
            return Ok(None);
        };
        let doc = self.without_vector(doc);
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::ReadFill);
        if let Some(cache) = &self.doc_cache {
            let (entry, size) = (doc.clone(), doc.to_string().len());
            if let Ok(mut cache) = cache.lock() {
                cache.put(collection_name, key, entry, size);
            }
        }
        Ok(Some(doc))
    }

    /// One paged document row exactly as stored, `embedding` included, under
    /// the same catalog check as [`Self::fetch_paged`] and without touching
    /// the document cache. Sidecar re-rank needs the stored vector, which
    /// cached documents do not carry, so it reads each candidate here once.
    pub(super) fn fetch_paged_row(
        &self,
        collection_name: &str,
        key: &str,
    ) -> Result<Option<Value>> {
        let state = self.read_state()?;
        if !state
            .keys
            .get(collection_name)
            .is_some_and(|keys| keys.contains(key))
        {
            return Ok(None);
        }
        let row = self
            .require_store()?
            .get_document_raw(collection_name, key)?;
        drop(state);
        Ok(row)
    }

    pub(super) fn cache_put(&self, collection_name: &str, key: &str, doc: &Value) {
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::WritePublication);
        if let Some(cache) = &self.doc_cache {
            let (entry, size) = (doc.clone(), doc.to_string().len());
            if let Ok(mut cache) = cache.lock() {
                cache.put(collection_name, key, entry, size);
            }
        }
    }

    pub(super) fn cache_remove(&self, collection_name: &str, key: &str) {
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::DeletePublication);
        if let Some(cache) = &self.doc_cache
            && let Ok(mut cache) = cache.lock()
        {
            cache.remove(collection_name, key);
        }
    }

    /// Caller holds the state write lock through durable drop and cleanup.
    pub(super) fn cache_remove_collection(&self, collection_name: &str) {
        if let Some(cache) = &self.doc_cache
            && let Ok(mut cache) = cache.lock()
        {
            cache.remove_collection(collection_name);
        }
    }

    /// `doc` as reads return it: without its stored vector, in every mode.
    pub(super) fn without_vector(&self, doc: Value) -> Value {
        super::vectors::split(doc).0
    }

    /// Whether the resident tree keeps stored vectors packed beside it
    /// (embedded mode); in sidecar mode the store and the sidecar hold them.
    pub(super) fn keeps_vectors(&self) -> bool {
        self.vector_mode == VectorMode::Embedded
    }
}

#[cfg(test)]
#[path = "paged_cache_tests.rs"]
mod cache_tests;

#[cfg(test)]
#[path = "paged_read_error_tests.rs"]
mod read_error_tests;

/// Paged documents for the shared traversal walk.
struct PagedSource<'a> {
    backend: &'a NativeBackend,
    index: &'a super::AdjacencyIndex,
    opts: &'a TraversalOpts,
}

impl super::traversal::TraversalSource for PagedSource<'_> {
    fn vertex(&self, vertex_id: &str) -> Result<Value> {
        let found = match vertex_id.split_once('/') {
            Some((collection, key)) => self.backend.fetch_paged(collection, key)?,
            None => None,
        };
        Ok(found.unwrap_or_else(|| json!({ "_id": vertex_id })))
    }

    fn edge_keys(&self, vertex_id: &str) -> Vec<String> {
        super::traversal::adjacent_keys(self.index, vertex_id, self.opts.direction)
    }

    fn edge(&self, key: &str) -> Result<Option<Value>> {
        self.backend.fetch_paged(&self.opts.edge_collection, key)
    }
}
