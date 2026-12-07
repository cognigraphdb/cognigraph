use std::collections::BTreeSet;
use std::sync::atomic::Ordering as AtomicOrdering;

use cognigraph_core::scoring::{embedding_in_range, score_descending};
use cognigraph_core::{CogniGraphError, Result, SearchHit, VectorSearchOpts};
use serde_json::Value;

use crate::sidecar::{SidecarEntry, VectorSidecar, partition, sidecar_path};

use super::helpers::{collection, cosine_from_values};
use super::{NativeBackend, VectorMode};
use crate::storage::StoreOp;

impl NativeBackend {
    /// Sidecar-mode search: mmap i8 stage-1 scan, exact re-rank from the
    /// redb truth. Returned documents are the in-memory (stripped) docs.
    pub(super) fn vector_search_sidecar(
        &self,
        collection_name: &str,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        // A rebuilt sidecar must include every write before its revision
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
        // The collection's published revision, not the store's: a commit is
        // durable before its delta is applied, and comparing against the
        // store would rebuild the sidecar in that window. Commits to other
        // collections leave it unchanged.
        let revision = state
            .published
            .collection_revision(collection_name)
            .ok_or_else(|| CogniGraphError::BackendError("no published store revision".into()))?;
        let current = |s: &&std::sync::Arc<VectorSidecar>| {
            s.applied_revision() == revision && !s.wants_rebuild()
        };

        let cached = self
            .sidecars
            .read()
            .map_err(|_| CogniGraphError::BackendError("sidecar lock poisoned".into()))?
            .get(collection_name)
            .filter(current)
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
                if let Some(sidecar) = sidecars.get(collection_name).filter(current) {
                    sidecar.clone()
                } else {
                    let path = sidecar_path(db_path, store.database_id(), collection_name);
                    // A file of this revision holds every write before it; one
                    // whose delta grew has absorbed commits, so its file is older.
                    let sidecar = match VectorSidecar::open_if_current(&path, revision) {
                        Some(existing) => existing,
                        None => {
                            self.sidecar_rebuilds.fetch_add(1, AtomicOrdering::Relaxed);
                            let mut entries = Vec::new();
                            let read_at =
                                store.for_each_document(collection_name, |key, doc| {
                                    if let Some((vector, model)) = searchable(&doc) {
                                        entries.push(SidecarEntry::new(key, &vector, model));
                                    }
                                    Ok(())
                                })?;
                            let (dim, base, extras) = partition(entries);
                            VectorSidecar::build(&path, read_at, dim, base, extras)?
                        }
                    };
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
            let mut scored: Vec<(f64, Value)> = Vec::new();
            for (_, key) in candidates {
                // One read: the stored row gives the exact vector, and the
                // returned document is that row without it. A candidate
                // deleted since the scan is skipped; an unreadable one fails.
                let Some(row) = self.fetch_paged_row(collection_name, &key)? else {
                    continue;
                };
                if !opts.model_name.as_ref().is_none_or(|model| {
                    row.get("model_name").and_then(Value::as_str) == Some(model.as_str())
                }) {
                    continue;
                }
                let score = row
                    .get("embedding")
                    .and_then(Value::as_array)
                    .and_then(|embedding| cosine_from_values(query_vector, embedding));
                if let Some(score) = score
                    && opts.threshold.is_none_or(|t| score >= t)
                {
                    scored.push((score, self.strip_embedding_if_sidecar(row)));
                }
            }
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
        let mut scored: Vec<(f64, &Value)> = Vec::new();
        for (_, key) in candidates {
            let Some(doc) = docs.get(&key) else {
                continue;
            };
            if !opts.model_name.as_ref().is_none_or(|model| {
                doc.get("model_name").and_then(Value::as_str) == Some(model.as_str())
            }) {
                continue;
            }
            // The stored row holds the exact vector; a row that cannot be
            // read fails the search rather than dropping the candidate.
            let Some(truth) = store.get_document_raw(collection_name, &key)? else {
                continue;
            };
            let score = truth
                .get("embedding")
                .and_then(Value::as_array)
                .and_then(|embedding| cosine_from_values(query_vector, embedding));
            if let Some(score) = score
                && opts.threshold.is_none_or(|t| score >= t)
            {
                scored.push((score, doc));
            }
        }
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

    /// Incremental sidecar maintenance, run by every commit while the state
    /// write lock is held: each row the commit wrote reaches the delta of
    /// its collection's cached sidecar, which is then marked current at the
    /// commit's revision. A sidecar whose delta could not take a row is left
    /// stale, so the next search rebuilds it from the store.
    pub(super) fn sidecars_after_commit(&self, ops: &[StoreOp<'_>], revision: uuid::Uuid) {
        if self.vector_mode != VectorMode::Sidecar {
            return;
        }
        let Ok(sidecars) = self.sidecars.read() else {
            return;
        };
        let mut failed = BTreeSet::new();
        for op in ops {
            let Some(sidecar) = sidecars.get(op.collection()) else {
                continue;
            };
            let (key, row) = match op {
                StoreOp::PutDocument { key, doc, .. } => (*key, searchable(doc)),
                StoreOp::DeleteDocument { key, .. } => (*key, None),
                _ => continue,
            };
            let (vector, model) = row.unzip();
            if let Err(e) = sidecar.apply_delta(key, vector.as_deref(), model.flatten()) {
                tracing::warn!(error = %e, collection = op.collection(), key, "sidecar delta rejected");
                failed.insert(op.collection());
            }
        }
        for op in ops {
            if let Some(sidecar) = sidecars.get(op.collection()) {
                sidecar.mark_applied(if failed.contains(op.collection()) {
                    uuid::Uuid::nil()
                } else {
                    revision
                });
            }
        }
    }
}

/// A row's searchable embedding and model name, if it has one in range.
fn searchable(doc: &Value) -> Option<(Vec<f64>, Option<&str>)> {
    let vector: Vec<f64> = doc
        .get("embedding")?
        .as_array()?
        .iter()
        .map(Value::as_f64)
        .collect::<Option<_>>()?;
    // Out of range rows are kept in the store but never scored.
    embedding_in_range(&vector).then(|| (vector, doc.get("model_name").and_then(Value::as_str)))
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
