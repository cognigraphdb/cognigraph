use std::collections::BTreeSet;
use std::sync::atomic::Ordering as AtomicOrdering;

use cognigraph_core::scoring::{embedding_in_range, score_descending};
use cognigraph_core::{CogniGraphError, Result, SearchHit, VectorSearchOpts};
use serde_json::Value;

use crate::sidecar::{SidecarEntry, VectorSidecar, partition, sidecar_path};

use super::helpers::{collection, cosine_from_values};
use super::{NativeBackend, VectorMode};

impl NativeBackend {
    /// Sidecar-mode search: mmap i8 stage-1 scan, exact re-rank from the
    /// redb truth. Returned documents are the in-memory (stripped) docs.
    pub(super) fn vector_search_sidecar(
        &self,
        collection_name: &str,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        // A rebuilt sidecar must include every write before its generation
        // stamp. Keep snapshot/build/publication ordered with writers; an old
        // build must not replace a sidecar that already absorbed a new delta.
        let state = self.read_state()?;
        // Nothing is built for a collection that does not exist.
        if !state.collection_types.contains_key(collection_name) {
            return Err(CogniGraphError::CollectionNotFound(
                collection_name.to_string(),
            ));
        }
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| CogniGraphError::BackendError("sidecar mode requires storage".into()))?;
        let db_path = self
            .db_path
            .as_ref()
            .expect("persistent backend has a path");
        // The published generation, not the store's: a commit is durable
        // before its delta is applied, and comparing against the store would
        // rebuild the sidecar in that window.
        let generation = state.published.generation;

        let cached = self
            .sidecars
            .read()
            .map_err(|_| CogniGraphError::BackendError("sidecar lock poisoned".into()))?
            .get(collection_name)
            .filter(|s| s.applied_generation() == generation && !s.wants_rebuild())
            .cloned();
        let sidecar = match cached {
            Some(sidecar) => sidecar,
            None => {
                // Serialize cold builds and recheck after waiting. Otherwise
                // concurrent readers can share the same temporary file and
                // replace each other's freshly published sidecars.
                let mut sidecars = self
                    .sidecars
                    .write()
                    .map_err(|_| CogniGraphError::BackendError("sidecar lock poisoned".into()))?;
                if let Some(sidecar) = sidecars
                    .get(collection_name)
                    .filter(|s| s.applied_generation() == generation && !s.wants_rebuild())
                {
                    sidecar.clone()
                } else {
                    let entries: Vec<SidecarEntry> = store
                        .scan_collection(collection_name)?
                        .into_iter()
                        .filter_map(|(key, doc)| {
                            let vector: Vec<f64> = doc
                                .get("embedding")?
                                .as_array()?
                                .iter()
                                .map(Value::as_f64)
                                .collect::<Option<_>>()?;
                            // Out of range rows are kept in the store but never scored.
                            if !embedding_in_range(&vector) {
                                return None;
                            }
                            Some(SidecarEntry {
                                key,
                                vector,
                                model: doc
                                    .get("model_name")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                            })
                        })
                        .collect();
                    let (dim, entries, extras) = partition(entries);
                    let path = sidecar_path(db_path, store.database_id(), collection_name);
                    let revision = state.published.revision.ok_or_else(|| {
                        CogniGraphError::BackendError("no published store revision".into())
                    })?;
                    let keys = entries
                        .iter()
                        .map(|entry| (entry.key.clone(), entry.model.clone()))
                        .collect();
                    let sidecar =
                        match VectorSidecar::open_if_current(&path, generation, revision, keys) {
                            Some(existing) => existing,
                            None => {
                                self.sidecar_rebuilds.fetch_add(1, AtomicOrdering::Relaxed);
                                VectorSidecar::build(&path, generation, revision, dim, entries)?
                            }
                        }
                        .with_extras(extras);
                    let sidecar = std::sync::Arc::new(sidecar);
                    #[cfg(test)]
                    self.pause_paged_test(super::paged_tests::PausePoint::SidecarPublication);
                    sidecars.insert(collection_name.to_string(), sidecar.clone());
                    sidecar
                }
            }
        };

        // Candidate resolution takes its own read locks. Never recursively
        // acquire the state lock while a writer could be waiting for it.
        drop(state);
        check_query_length(collection_name, query_vector.len(), sidecar.dimensions())?;
        let candidates = sidecar.scan_top(
            query_vector,
            opts.limit.saturating_mul(4).max(32),
            opts.model_name.as_deref(),
        );

        if self.paged() {
            let mut scored: Vec<(f64, Value)> = candidates
                .into_iter()
                .filter_map(|(_, key)| {
                    // One read: the stored row gives the exact vector, and
                    // the returned document is that row without it.
                    let row = self.fetch_paged_row(collection_name, &key).ok().flatten()?;
                    if !opts.model_name.as_ref().is_none_or(|model| {
                        row.get("model_name").and_then(Value::as_str) == Some(model.as_str())
                    }) {
                        return None;
                    }
                    let score =
                        cosine_from_values(query_vector, row.get("embedding")?.as_array()?)?;
                    opts.threshold
                        .is_none_or(|t| score >= t)
                        .then(|| (score, self.strip_embedding_if_sidecar(row)))
                })
                .collect();
            scored.sort_by(|a, b| score_descending(a.0, b.0));
            scored.truncate(opts.limit);
            return Ok(scored
                .into_iter()
                .map(|(score, document)| SearchHit {
                    document,
                    score,
                    source: Some("native".into()),
                })
                .collect());
        }
        let state = self.read_state()?;
        let docs = collection(&state, collection_name)?;
        let mut scored: Vec<(f64, &Value)> = candidates
            .into_iter()
            .filter_map(|(_, key)| {
                let doc = docs.get(&key)?;
                if !opts.model_name.as_ref().is_none_or(|model| {
                    doc.get("model_name").and_then(Value::as_str) == Some(model.as_str())
                }) {
                    return None;
                }
                let truth = store.get_document_raw(collection_name, &key).ok()??;
                let score = cosine_from_values(query_vector, truth.get("embedding")?.as_array()?)?;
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

    /// Number of full sidecar file (re)builds — diagnostics; incremental
    /// deltas keep this flat under steady writes.
    pub fn sidecar_rebuild_count(&self) -> u64 {
        self.sidecar_rebuilds.load(AtomicOrdering::Relaxed)
    }

    /// Incremental sidecar maintenance: after a document write, feed the
    /// (pre-strip) embedding into the cached sidecar's delta so the next
    /// search needs no rebuild. No cached sidecar → nothing to do (the
    /// next search rebuilds from redb truth).
    /// Caller must hold the state write lock from commit through publication.
    pub(super) fn sidecar_apply_write(
        &self,
        collection_name: &str,
        key: &str,
        doc: Option<&Value>,
    ) {
        if self.vector_mode != VectorMode::Sidecar {
            return;
        }
        let Ok(guard) = self.sidecars.read() else {
            return;
        };
        let Some(sidecar) = guard.get(collection_name) else {
            return;
        };
        let generation = match self.store.as_ref().map(|s| s.data_generation()) {
            Some(Ok(generation)) => generation,
            _ => return,
        };
        let vector: Option<Vec<f64>> = doc
            .and_then(|d| d.get("embedding"))
            .and_then(Value::as_array)
            .and_then(|a| a.iter().map(Value::as_f64).collect())
            .filter(|vector: &Vec<f64>| embedding_in_range(vector));
        let model = doc
            .and_then(|doc| doc.get("model_name"))
            .and_then(Value::as_str);
        if let Err(e) = sidecar.apply_delta(key, vector.as_deref(), model, generation) {
            tracing::warn!(error = %e, collection = collection_name, key, "sidecar delta rejected");
        }
    }
}

/// Refuse an empty query vector.
pub(super) fn check_query_not_empty(query_vector: &[f64]) -> Result<()> {
    if query_vector.is_empty() {
        return Err(CogniGraphError::ValidationError(
            "the query vector is empty".into(),
        ));
    }
    Ok(())
}

/// Refuse a query whose length differs from that of every stored vector,
/// naming the stored lengths. A collection that holds no vector accepts any
/// length (and finds nothing); an empty stored vector matches nothing and is
/// not counted.
pub(super) fn check_query_length(
    collection_name: &str,
    query_len: usize,
    stored: impl IntoIterator<Item = usize>,
) -> Result<()> {
    let stored: BTreeSet<usize> = stored.into_iter().filter(|len| *len > 0).collect();
    if stored.is_empty() || stored.contains(&query_len) {
        return Ok(());
    }
    let lengths: Vec<String> = stored.iter().map(usize::to_string).collect();
    let lengths = match lengths.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => lengths.concat(),
    };
    Err(CogniGraphError::ValidationError(format!(
        "the query vector's dimension is {query_len}; the vectors in `{collection_name}` \
         have dimension {lengths}"
    )))
}

#[cfg(test)]
#[path = "vector_rerank_tests.rs"]
mod rerank_tests;
