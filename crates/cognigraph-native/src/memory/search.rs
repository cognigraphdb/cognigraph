//! Traversal, vector search, and text search bodies for the `GraphBackend`
//! impl — synchronous inherent methods; `backend.rs` delegates to them.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering as AtomicOrdering;

use cognigraph_core::scoring::score_descending;
use cognigraph_core::{
    CogniGraphError, PredicateSet, Result, SearchHit, TextSearchResult, TraversalOpts,
    TraversalPath, VectorSearchOpts,
};
use rayon::prelude::*;
use serde_json::Value;

use crate::text_index::TextIndex;

use super::NativeState;
use super::helpers::{collection, cosine, full_vertex_doc};
use super::{NativeBackend, VectorMode, quantize};

impl NativeBackend {
    pub(super) fn traverse_impl(
        &self,
        start_vertex: &str,
        opts: &TraversalOpts,
    ) -> Result<Vec<TraversalPath>> {
        cognigraph_core::check_edge_sources(&opts.edges)?;
        if self.paged() {
            return self.traverse_paged(start_vertex, opts);
        }
        // Cached adjacency indexes (stamped per edge collection): traversals
        // are O(degree) per vertex instead of O(E) per call. Confidence and
        // direction filters apply at expansion time.
        let (state, indexes) = self.read_with_current(
            || self.adjacency_indexes(&opts.edges),
            |state, indexes| self.adjacency_current(state, &opts.edges, indexes),
        )?;
        let names = opts.edges.iter().map(|edges| &edges.collection);
        let indexes = match indexes {
            Some(indexes) => indexes,
            None => names
                .clone()
                .map(|name| self.adjacency_index_locked(&state, name))
                .collect::<Result<_>>()?,
        };
        let source = ResidentSource {
            state: &state,
            indexes: &indexes,
            edges: names
                .map(|name| collection(&state, name))
                .collect::<Result<_>>()?,
        };
        super::traversal::walk(&source, start_vertex, opts)
    }

    pub(super) fn vector_search_impl(
        &self,
        collection_name: &str,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        super::vector::check_query_not_empty(query_vector)?;
        cognigraph_core::scoring::check_query_vector_range(query_vector)?;
        if self.vector_mode == VectorMode::Sidecar {
            return self.vector_search_sidecar(collection_name, query_vector, opts);
        }
        let (state, index) = self.read_with_current(
            || self.quantized_index(collection_name),
            |_, index| index.version == self.collection_version(collection_name),
        )?;
        let docs = collection(&state, collection_name)?;
        let index = match index {
            Some(index) => index,
            None => self.quantized_index_locked(&state, collection_name)?,
        };

        // Stage 1: int8 scan — approximate cosine via integer dot products,
        // oversampled 4x (min 32) so quantization error cannot evict true
        // top-k candidates at realistic error rates (<0.5% for int8).
        super::vector::check_query_length(
            collection_name,
            query_vector.len(),
            index.entries.iter().map(|entry| entry.values.len()),
        )?;
        let query_norm = query_vector.iter().map(|v| v * v).sum::<f64>().sqrt();
        if query_norm == 0.0 || index.entries.is_empty() {
            return Ok(Vec::new());
        }
        let (q_values, q_scale, _) = quantize(query_vector);
        let filter = PredicateSet::new(&opts.filter);
        // Only the best candidates are kept, by (score, entry position), the
        // order a stable full sort of the scan used to give.
        let candidates = crate::topk::best(
            index
                .entries
                .par_iter()
                .enumerate()
                .with_min_len(crate::topk::split_len(index.entries.len()))
                .filter(|(_, entry)| {
                    entry.values.len() == query_vector.len()
                        && opts
                            .model_name
                            .as_ref()
                            .is_none_or(|model| entry.model.as_deref() == Some(model.as_str()))
                        && entry.norm > 0.0
                        && (opts.filter.is_empty()
                            || docs.get(&entry.key).is_some_and(|doc| filter.matches(doc)))
                })
                .map(|(position, entry)| {
                    let dot = crate::dot::dot(&q_values, &entry.values, |v| v);
                    let approx = dot as f64 * q_scale * entry.scale / (query_norm * entry.norm);
                    (approx, position)
                }),
            opts.limit.saturating_mul(4).max(32),
            |a, b| crate::topk::score_descending(a.0, b.0).then(a.1.cmp(&b.1)),
        );

        // Stage 2: exact f64 re-rank of the candidates; thresholds and
        // returned scores use exact cosine only.
        let mut scored: Vec<(f64, &Value)> = candidates
            .into_iter()
            .filter_map(|(_, position)| {
                let key = &index.entries[position].key;
                let doc = docs.get(key)?;
                let values = state.vector(collection_name, key)?.numbers()?;
                let score = cosine(query_vector, &values)?;
                opts.threshold
                    .is_none_or(|t| score >= t)
                    .then_some((score, doc))
            })
            .collect();
        scored.sort_by(|a, b| score_descending(a.0, b.0));
        scored.truncate(opts.limit);
        Ok(scored
            .into_iter()
            .map(|(score, doc)| SearchHit {
                document: doc.clone(),
                score,
                source: Some("native".into()),
            })
            .collect())
    }

    /// The text index for `version`: cached, opened from its saved
    /// directory, or built. Searches that miss the cache together wait for
    /// one of them to do the work and then share its result; a persistent
    /// index has one directory per identity, and two builds in it destroy
    /// each other's files.
    ///
    /// `version` is the revision the caller read on entry. Inside the gate,
    /// `current` gives the revision to use instead: a search that read its
    /// revision before a write may find the index that another search built
    /// after it. `build` stamps the index with the revision of the data it
    /// read.
    pub(super) fn current_text_index(
        &self,
        cache_key: &str,
        version: &str,
        fields: &[String],
        dir: Option<&Path>,
        current: impl FnOnce() -> Result<String>,
        build: impl FnOnce() -> Result<TextIndex>,
    ) -> Result<Arc<TextIndex>> {
        if let Some(index) = self.cached_text_index(cache_key, version)? {
            return Ok(index);
        }
        let mut evicted = None;
        let index = self.text_index_gates.exclusive(cache_key, || {
            let version = current()?;
            let version = version.as_str();
            // Checked again: the thread that held the gate before this one
            // has usually published the index this search needs.
            if let Some(index) = self.cached_text_index(cache_key, version)? {
                return Ok(index);
            }
            let warm =
                dir.and_then(|dir| TextIndex::open_if_current(dir, fields, version, cache_key));
            let built = warm.is_none();
            let index = Arc::new(match warm {
                Some(index) => index,
                None => {
                    self.text_index_builds.fetch_add(1, AtomicOrdering::Relaxed);
                    #[cfg(test)]
                    self.pause_paged_test(super::paged_tests::PausePoint::TextBuild);
                    build()?
                }
            });
            evicted = self.insert_text_index(cache_key, index.clone())?;
            if built {
                self.save_text_index(cache_key, &index, dir);
            }
            Ok(index)
        });
        self.retire_text_index(evicted);
        index
    }

    /// Queue a copy of a freshly built index to be saved beside a
    /// persistent store, for warm starts. The search does not wait for it.
    pub(super) fn save_text_index(
        &self,
        cache_key: &str,
        index: &Arc<TextIndex>,
        dir: Option<&Path>,
    ) {
        if let Some(dir) = dir {
            self.text_index_saves.queue(
                cache_key,
                index.clone(),
                dir.to_path_buf(),
                self.text_indexes.clone(),
                self.text_index_gates.clone(),
            );
        }
    }

    pub(super) fn cached_text_index(
        &self,
        cache_key: &str,
        version: &str,
    ) -> Result<Option<Arc<TextIndex>>> {
        Ok(self
            .text_indexes
            .read()
            .map_err(|_| CogniGraphError::BackendError("text index lock poisoned".into()))?
            .get(cache_key)
            .filter(|cached| cached.index.version == version)
            .map(super::lifecycle::CachedText::touch))
    }

    /// Number of text index builds — diagnostics. Searches that miss the
    /// cache together share one build, and a warm start from a saved index
    /// is not a build.
    pub fn text_index_build_count(&self) -> u64 {
        self.text_index_builds.load(AtomicOrdering::Relaxed)
    }

    /// Wait until every text index copy queued for saving beside the store
    /// is saved or discarded. Searches never wait for these saves; dropping
    /// the backend does.
    pub fn flush_text_index_saves(&self) {
        self.text_index_saves.flush();
    }

    /// BM25 via a lazily built in-RAM tantivy index (rebuilt when the
    /// collection changes — same invalidation as the vector indexes).
    pub(super) fn text_search_impl(
        &self,
        collection_name: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<TextSearchResult> {
        cognigraph_core::text::validate_text_search_fields(fields)?;
        let cache_key = crate::text_index::index_identity(
            self.store.as_ref().map(|store| store.database_id()),
            collection_name,
            fields,
        );
        if self.paged() {
            let state = self.read_state()?;
            if !state.keys.contains_key(collection_name) {
                return Err(CogniGraphError::CollectionNotFound(
                    collection_name.to_string(),
                ));
            }
            drop(state);
            return self.text_search_paged(collection_name, query, fields, limit);
        }
        let index_dir = self
            .db_path
            .as_ref()
            .filter(|_| self.store.is_some())
            .map(|db_path| crate::derivative::derivative_path(db_path, &cache_key, "tantivy"));
        // The index is built from a copy of the indexed fields taken under
        // the read lock and used only if the collection has not been written
        // since. Lock order everywhere: build gate, then state lock.
        for _ in 0..super::derived::UNLOCKED_BUILD_ATTEMPTS {
            let version = {
                let state = self.read_state()?;
                if collection(&state, collection_name)?.is_empty() {
                    return Ok(no_vocabulary());
                }
                self.text_version(&state, collection_name)?
            };
            let index = self.current_text_index(
                &cache_key,
                &version,
                fields,
                index_dir.as_deref(),
                || Ok(version.clone()),
                || {
                    let fields_only = {
                        let state = self.read_state()?;
                        text_fields_of(collection(&state, collection_name)?, fields)
                    };
                    TextIndex::build(&fields_only, fields, &version)
                },
            )?;
            let state = self.read_state()?;
            if self.text_version(&state, collection_name)? == version {
                return text_hits(&index, collection(&state, collection_name)?, query, limit);
            }
        }
        // Writes to the collection kept outrunning the build: build and
        // search under one hold of the read lock, inside the gate.
        let mut evicted = None;
        let hits = self.text_index_gates.exclusive(&cache_key, || {
            let state = self.read_state()?;
            let docs = collection(&state, collection_name)?;
            if docs.is_empty() {
                return Ok(no_vocabulary());
            }
            let version = self.text_version(&state, collection_name)?;
            let index = match self.cached_text_index(&cache_key, &version)? {
                Some(index) => index,
                None => {
                    self.text_index_builds.fetch_add(1, AtomicOrdering::Relaxed);
                    let index = Arc::new(TextIndex::build(docs, fields, &version)?);
                    evicted = self.insert_text_index(&cache_key, index.clone())?;
                    self.save_text_index(&cache_key, &index, index_dir.as_deref());
                    index
                }
            };
            text_hits(&index, docs, query, limit)
        });
        self.retire_text_index(evicted);
        hits
    }
}

impl NativeBackend {
    /// The stamp text indexes of `collection` are built for: the
    /// collection's last published revision in a persistent store (unique
    /// across divergent backup restores, and saved with the index for warm
    /// starts), otherwise its process-local write stamp. Taken from the
    /// state, not the store: a commit is durable before its memory change is
    /// published, and an index built from memory must carry the revision of
    /// the memory it read.
    pub(super) fn text_version(
        &self,
        state: &NativeState,
        collection_name: &str,
    ) -> Result<String> {
        if self.store.is_none() {
            return Ok(self.collection_version(collection_name).to_string());
        }
        state
            .published
            .collection_revision(collection_name)
            .map(|revision| revision.to_string())
            .ok_or_else(|| CogniGraphError::BackendError("no published store revision".into()))
    }
}

/// The documents with only the string fields a text index reads.
fn text_fields_of(
    docs: &std::collections::BTreeMap<String, Value>,
    fields: &[String],
) -> std::collections::BTreeMap<String, Value> {
    docs.iter()
        .map(|(key, doc)| {
            let kept: serde_json::Map<String, Value> = fields
                .iter()
                .filter_map(|name| {
                    doc.get(name)
                        .filter(|value| value.is_string())
                        .map(|value| (name.clone(), value.clone()))
                })
                .collect();
            (key.clone(), Value::Object(kept))
        })
        .collect()
}

fn text_hits(
    index: &TextIndex,
    docs: &std::collections::BTreeMap<String, Value>,
    query: &str,
    limit: usize,
) -> Result<TextSearchResult> {
    let hits = index
        .search(query, limit)?
        .into_iter()
        .filter_map(|(score, key)| {
            Some(SearchHit {
                document: docs.get(&key)?.clone(),
                score,
                source: Some("text".into()),
            })
        })
        .take(limit)
        .collect();
    Ok(TextSearchResult {
        hits,
        term_coverage: Some(index.term_coverage(query)),
    })
}

/// The answer for a collection with no documents: no hits, and no word of
/// the query is known.
fn no_vocabulary() -> TextSearchResult {
    TextSearchResult {
        hits: Vec::new(),
        term_coverage: Some(0.0),
    }
}

/// Resident documents for the shared traversal walk.
struct ResidentSource<'a> {
    state: &'a NativeState,
    /// Of each listed edge collection, its index and its rows.
    indexes: &'a [Arc<super::AdjacencyIndex>],
    edges: Vec<&'a std::collections::BTreeMap<String, Value>>,
}

impl super::traversal::TraversalSource for ResidentSource<'_> {
    fn vertex(&self, vertex_id: &str) -> Result<Arc<Value>> {
        Ok(Arc::new(full_vertex_doc(self.state, vertex_id)))
    }

    fn indexes(&self) -> &[Arc<super::AdjacencyIndex>] {
        self.indexes
    }

    fn current(&self) -> bool {
        true
    }

    fn edge(&self, (place, key): super::traversal::EdgeId) -> Result<Option<Arc<Value>>> {
        Ok(self.edges[place].get(key).cloned().map(Arc::new))
    }
}
