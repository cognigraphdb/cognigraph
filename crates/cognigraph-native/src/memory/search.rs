//! Traversal, vector search, and text search bodies for the `GraphBackend`
//! impl — synchronous inherent methods; `backend.rs` delegates to them.

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering as AtomicOrdering;

use cognigraph_core::{
    CogniGraphError, Direction, Result, SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use rayon::prelude::*;
use serde_json::Value;

use crate::text_index::TextIndex;

use super::NativeState;
use super::helpers::{collection, confidence, cosine_from_values, full_vertex_doc, next_vertex};
use super::{NativeBackend, VectorMode, quantize};

impl NativeBackend {
    pub(super) fn traverse_impl(
        &self,
        start_vertex: &str,
        opts: &TraversalOpts,
    ) -> Result<Vec<TraversalPath>> {
        if self.paged() {
            return self.traverse_paged(start_vertex, opts);
        }
        // Cached adjacency index (stamped per edge collection): traversals
        // are O(degree) per vertex instead of O(E) per call. Confidence and
        // direction filters apply at expansion time.
        let (state, index) = self.read_with_current(&opts.edge_collection, || {
            self.adjacency_index(&opts.edge_collection)
        })?;
        let edges = collection(&state, &opts.edge_collection)?;
        let index = match index {
            Some(index) => index,
            None => self.adjacency_index_locked(edges, &opts.edge_collection)?,
        };
        let empty: Vec<String> = Vec::new();
        let neighbors = |vertex: &str| -> Vec<&Value> {
            let mut keys: Vec<&String> = Vec::new();
            if matches!(opts.direction, Direction::Outbound | Direction::Any) {
                keys.extend(index.from.get(vertex).unwrap_or(&empty));
            }
            if matches!(opts.direction, Direction::Inbound | Direction::Any) {
                keys.extend(index.to.get(vertex).unwrap_or(&empty));
            }
            keys.into_iter()
                .filter_map(|key| edges.get(key))
                .filter(|edge| {
                    !opts
                        .min_confidence
                        .is_some_and(|min_confidence| confidence(edge) < min_confidence)
                })
                .collect()
        };

        let mut paths = Vec::new();
        let mut expanded = 0usize;
        let mut queue = VecDeque::from([(
            start_vertex.to_string(),
            vec![full_vertex_doc(&state, start_vertex)],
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

            for edge in neighbors(current.as_str()) {
                let Some(next) = next_vertex(edge, &current, opts.direction) else {
                    continue;
                };
                if vertices
                    .iter()
                    .any(|vertex| vertex.get("_id").and_then(Value::as_str) == Some(next.as_str()))
                {
                    continue;
                }
                // Every expansion copies the documents along the path, so the
                // budget is charged here, before the copy.
                expanded += 1;
                if expanded > cognigraph_core::MAX_TRAVERSAL_PATHS {
                    return Err(cognigraph_core::traversal_budget_exceeded(start_vertex));
                }
                let mut next_vertices = vertices.clone();
                next_vertices.push(full_vertex_doc(&state, &next));
                let mut next_edges = path_edges.clone();
                next_edges.push((*edge).clone());
                queue.push_back((next, next_vertices, next_edges));
            }
        }

        Ok(paths)
    }

    pub(super) fn vector_search_impl(
        &self,
        collection_name: &str,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        if self.vector_mode == VectorMode::Sidecar {
            return self.vector_search_sidecar(collection_name, query_vector, opts);
        }
        let (state, index) =
            self.read_with_current(collection_name, || self.quantized_index(collection_name))?;
        let docs = collection(&state, collection_name)?;
        let index = match index {
            Some(index) => index,
            None => self.quantized_index_locked(docs, collection_name)?,
        };

        // Stage 1: int8 scan — approximate cosine via integer dot products,
        // oversampled 4x (min 32) so quantization error cannot evict true
        // top-k candidates at realistic error rates (<0.5% for int8).
        let query_norm = query_vector.iter().map(|v| v * v).sum::<f64>().sqrt();
        if query_norm == 0.0 || index.entries.is_empty() {
            return Ok(Vec::new());
        }
        let (q_values, q_scale, _) = quantize(query_vector);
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
                })
                .map(|(position, entry)| {
                    let dot: i64 = q_values
                        .iter()
                        .zip(&entry.values)
                        .map(|(a, b)| i64::from(*a) * i64::from(*b))
                        .sum();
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
                let doc = docs.get(&index.entries[position].key)?;
                let values = doc.get("embedding")?.as_array()?;
                let score = cosine_from_values(query_vector, values)?;
                opts.threshold
                    .is_none_or(|t| score >= t)
                    .then_some((score, doc))
            })
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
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
    pub(super) fn current_text_index(
        &self,
        cache_key: &str,
        version: &str,
        fields: &[String],
        dir: Option<&Path>,
        build: impl FnOnce() -> Result<TextIndex>,
    ) -> Result<Arc<TextIndex>> {
        if let Some(index) = self.cached_text_index(cache_key, version)? {
            return Ok(index);
        }
        self.text_index_gates.exclusive(cache_key, || {
            // Checked again: the thread that held the gate before this one
            // has usually published the index this search needs.
            if let Some(index) = self.cached_text_index(cache_key, version)? {
                return Ok(index);
            }
            let warm =
                dir.and_then(|dir| TextIndex::open_if_current(dir, fields, version, cache_key));
            let index = Arc::new(match warm {
                Some(index) => index,
                None => {
                    self.text_index_builds.fetch_add(1, AtomicOrdering::Relaxed);
                    #[cfg(test)]
                    self.pause_paged_test(super::paged_tests::PausePoint::TextBuild);
                    build()?
                }
            });
            self.text_indexes
                .write()
                .map_err(|_| CogniGraphError::BackendError("text index lock poisoned".into()))?
                .insert(cache_key.to_string(), index.clone());
            Ok(index)
        })
    }

    fn cached_text_index(&self, cache_key: &str, version: &str) -> Result<Option<Arc<TextIndex>>> {
        Ok(self
            .text_indexes
            .read()
            .map_err(|_| CogniGraphError::BackendError("text index lock poisoned".into()))?
            .get(cache_key)
            .filter(|index| index.version == version)
            .cloned())
    }

    /// Number of text index builds — diagnostics. Searches that miss the
    /// cache together share one build, and a warm start from a saved index
    /// is not a build.
    pub fn text_index_build_count(&self) -> u64 {
        self.text_index_builds.load(AtomicOrdering::Relaxed)
    }

    /// BM25 via a lazily built in-RAM tantivy index (rebuilt when the
    /// collection changes — same invalidation as the vector indexes).
    pub(super) fn text_search_impl(
        &self,
        collection_name: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        crate::text_index::validate_text_search_fields(fields)?;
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
                    return Ok(Vec::new());
                }
                self.text_version(&state, collection_name)?
            };
            let index = self.current_text_index(
                &cache_key,
                &version,
                fields,
                index_dir.as_deref(),
                || {
                    let fields_only = {
                        let state = self.read_state()?;
                        text_fields_of(collection(&state, collection_name)?, fields)
                    };
                    TextIndex::build(
                        &fields_only,
                        fields,
                        &version,
                        index_dir.as_deref(),
                        &cache_key,
                    )
                },
            )?;
            let state = self.read_state()?;
            if self.text_version(&state, collection_name)? == version {
                return text_hits(&index, collection(&state, collection_name)?, query, limit);
            }
        }
        // Writes to the collection kept outrunning the build: build and
        // search under one hold of the read lock, inside the gate.
        self.text_index_gates.exclusive(&cache_key, || {
            let state = self.read_state()?;
            let docs = collection(&state, collection_name)?;
            if docs.is_empty() {
                return Ok(Vec::new());
            }
            let version = self.text_version(&state, collection_name)?;
            let index = match self.cached_text_index(&cache_key, &version)? {
                Some(index) => index,
                None => {
                    self.text_index_builds.fetch_add(1, AtomicOrdering::Relaxed);
                    let index = Arc::new(TextIndex::build(
                        docs,
                        fields,
                        &version,
                        index_dir.as_deref(),
                        &cache_key,
                    )?);
                    self.text_indexes
                        .write()
                        .map_err(|_| {
                            CogniGraphError::BackendError("text index lock poisoned".into())
                        })?
                        .insert(cache_key.clone(), index.clone());
                    index
                }
            };
            text_hits(&index, docs, query, limit)
        })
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
) -> Result<Vec<SearchHit>> {
    Ok(index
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
        .collect())
}
