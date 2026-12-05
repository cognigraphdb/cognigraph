use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use lru::LruCache;

use cognigraph_core::{Direction, Result, SearchHit, TraversalOpts, TraversalPath};
use serde_json::{Value, json};

use crate::text_index::TextIndex;

use super::helpers::{confidence, next_vertex};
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
    ) -> Result<Vec<SearchHit>> {
        let store = self.require_store()?;
        let version = store.collection_revision(collection_name)?.to_string();
        let cache_key =
            crate::text_index::index_identity(Some(store.database_id()), collection_name, fields);
        let db_path = self.db_path.as_ref().expect("paged backend has a path");
        let dir = crate::derivative::derivative_path(db_path, &cache_key, "tantivy");
        let index = self.current_text_index(&cache_key, &version, fields, Some(&dir), || {
            let docs: BTreeMap<String, Value> = store
                .scan_collection(collection_name)?
                .into_iter()
                .collect();
            TextIndex::build(&docs, fields, &version, Some(&dir), &cache_key)
        })?;
        Ok(index
            .search(query, limit)?
            .into_iter()
            .filter_map(|(score, key)| {
                Some(SearchHit {
                    document: self.fetch_paged(collection_name, &key).ok().flatten()?,
                    score,
                    source: Some("text".into()),
                })
            })
            .take(limit)
            .collect())
    }

    /// Paged traversal: adjacency built from a redb scan (stamped per edge
    /// collection), vertex/edge documents resolved through the LRU cache.
    pub(super) fn traverse_paged(
        &self,
        start_vertex: &str,
        opts: &TraversalOpts,
    ) -> Result<Vec<TraversalPath>> {
        let index = self.adjacency_index(&opts.edge_collection)?;

        let fetch_vertex = |vertex_id: &str| -> Value {
            vertex_id
                .split_once('/')
                .and_then(|(collection, key)| self.fetch_paged(collection, key).ok().flatten())
                .unwrap_or_else(|| json!({ "_id": vertex_id }))
        };
        let empty: Vec<String> = Vec::new();
        let mut paths = Vec::new();
        let mut expanded = 0usize;
        let mut queue = VecDeque::from([(
            start_vertex.to_string(),
            vec![fetch_vertex(start_vertex)],
            Vec::<Value>::new(),
        )]);
        while let Some((current, vertices, path_edges)) = queue.pop_front() {
            let depth = path_edges.len();
            if depth >= opts.min_depth as usize && depth <= opts.max_depth as usize {
                paths.push(TraversalPath {
                    vertices: vertices.clone(),
                    edges: path_edges.clone(),
                    depth,
                    score: path_edges.iter().map(confidence).product::<f64>()
                        * opts.path_decay.powi(depth as i32),
                });
            }
            if depth >= opts.max_depth as usize {
                continue;
            }
            let mut edge_keys: Vec<&String> = Vec::new();
            if matches!(opts.direction, Direction::Outbound | Direction::Any) {
                edge_keys.extend(index.from.get(&current).unwrap_or(&empty));
            }
            if matches!(opts.direction, Direction::Inbound | Direction::Any) {
                edge_keys.extend(index.to.get(&current).unwrap_or(&empty));
            }
            for edge_key in edge_keys {
                let Some(edge) = self.fetch_paged(&opts.edge_collection, edge_key)? else {
                    continue;
                };
                if opts
                    .min_confidence
                    .is_some_and(|min_confidence| confidence(&edge) < min_confidence)
                {
                    continue;
                }
                let Some(next) = next_vertex(&edge, &current, opts.direction) else {
                    continue;
                };
                if vertices
                    .iter()
                    .any(|vertex| vertex.get("_id").and_then(Value::as_str) == Some(next.as_str()))
                {
                    continue;
                }
                expanded += 1;
                if expanded > cognigraph_core::MAX_TRAVERSAL_PATHS {
                    return Err(cognigraph_core::traversal_budget_exceeded(start_vertex));
                }
                let mut next_vertices = vertices.clone();
                next_vertices.push(fetch_vertex(&next));
                let mut next_edges = path_edges.clone();
                next_edges.push(edge);
                queue.push_back((next, next_vertices, next_edges));
            }
        }
        Ok(paths)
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
        let doc = self.strip_embedding_if_sidecar(doc);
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

    pub(super) fn strip_embedding_if_sidecar(&self, mut doc: Value) -> Value {
        if self.vector_mode == VectorMode::Sidecar
            && let Value::Object(obj) = &mut doc
        {
            obj.remove("embedding");
        }
        doc
    }
}

#[cfg(test)]
#[path = "paged_cache_tests.rs"]
mod cache_tests;
