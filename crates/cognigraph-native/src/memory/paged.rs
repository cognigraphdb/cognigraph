use std::sync::Arc;

use lru::LruCache;

use cognigraph_core::{Result, TraversalOpts, TraversalPath};
use serde_json::{Value, json};

use super::derived::UNLOCKED_BUILD_ATTEMPTS;
use super::traversal::EdgeId;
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
    fn put(&mut self, collection: &str, key: &str, value: impl Into<Arc<Value>>, size: usize) {
        self.remove(collection, key);
        if size > self.cap {
            return;
        }
        self.entries
            .put(entry_key(collection, key), (value.into(), size));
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
    /// Paged traversal: adjacency built from a redb scan (stamped per edge
    /// collection), vertex/edge documents resolved through the LRU cache.
    /// When a write overtakes an index, the walk checks every edge it reads.
    pub(super) fn traverse_paged(
        &self,
        start_vertex: &str,
        opts: &TraversalOpts,
    ) -> Result<Vec<TraversalPath>> {
        let mut indexes = self.adjacency_indexes(&opts.edges)?;
        // One index has no other to agree with, and the walk checks it itself.
        if opts.edges.len() > 1 {
            for _ in 1..UNLOCKED_BUILD_ATTEMPTS {
                let state = self.read_state()?;
                if self.adjacency_current(&state, &opts.edges, &indexes) {
                    break;
                }
                drop(state);
                indexes = self.adjacency_indexes(&opts.edges)?;
            }
        }
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::TraversalEdges);
        let source = PagedSource {
            backend: self,
            indexes: &indexes,
            opts,
        };
        super::traversal::walk(&source, start_vertex, opts)
    }

    /// Read one document in paged mode: LRU cache, then redb (embedding
    /// stripped — paged implies sidecar).
    pub(super) fn fetch_paged(
        &self,
        collection_name: &str,
        key: &str,
    ) -> Result<Option<Arc<Value>>> {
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
        let hit = self
            .doc_cache
            .as_ref()
            .and_then(|cache| cache.lock().ok()?.get(collection_name, key));
        if let Some(doc) = hit {
            return Ok(Some(doc));
        }
        let Some((doc, stored_bytes)) = self
            .require_store()?
            .get_document_sized(collection_name, key)?
        else {
            return Ok(None);
        };
        // Unchanged rows already have an exact encoded length. Only a
        // stripped embedding or marker requires recounting the smaller view.
        let stripped = doc.get(super::vectors::EMBEDDING).is_some()
            || doc.get(super::vectors::MARKER).is_some();
        let doc = Arc::new(self.without_vector(doc));
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::ReadFill);
        if let Some(cache) = &self.doc_cache {
            let size = if stripped {
                cognigraph_core::json_text_len(&doc)
            } else {
                stored_bytes
            };
            if let Ok(mut cache) = cache.lock() {
                cache.put(collection_name, key, doc.clone(), size);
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
            let (entry, size) = (doc.clone(), cognigraph_core::json_text_len(doc));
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
    indexes: &'a [Arc<super::AdjacencyIndex>],
    opts: &'a TraversalOpts,
}

impl super::traversal::TraversalSource for PagedSource<'_> {
    fn vertex(&self, vertex_id: &str) -> Result<Arc<Value>> {
        let found = match vertex_id.split_once('/') {
            Some((collection, key)) => self.backend.fetch_paged(collection, key)?,
            None => None,
        };
        Ok(found.unwrap_or_else(|| Arc::new(json!({ "_id": vertex_id }))))
    }

    fn indexes(&self) -> &[Arc<super::AdjacencyIndex>] {
        self.indexes
    }

    fn current(&self) -> bool {
        // Only a change to one of these edge collections can invalidate the
        // projection.
        let (edges, indexes) = (&self.opts.edges, self.indexes);
        let state = self.backend.read_state();
        state.is_ok_and(|state| self.backend.adjacency_current(&state, edges, indexes))
    }

    fn edge(&self, (place, key): EdgeId) -> Result<Option<Arc<Value>>> {
        let collection = &self.opts.edges[place].collection;
        self.backend.fetch_paged(collection, key)
    }
}
