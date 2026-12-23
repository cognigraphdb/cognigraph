use std::collections::BTreeSet;
use std::sync::atomic::Ordering as AtomicOrdering;

use cognigraph_core::scoring::embedding_in_range;
use cognigraph_core::{CogniGraphError, PredicateSet, Result, SearchHit, VectorSearchOpts};
use serde_json::Value;

use crate::sidecar::{SidecarEntry, VectorSidecar, partition, sidecar_path};

use super::helpers::collection;
use super::vector_filter::best_hits;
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
        let candidates = self.sidecar_candidates(collection_name, &sidecar, query_vector, opts)?;
        let filter = PredicateSet::new(&opts.filter);
        let mut scored: Vec<(f64, Value)> = Vec::new();

        if self.paged() {
            for key in candidates {
                // One read: the stored row gives the exact vector, and the
                // returned document is that row without it. A candidate
                // deleted since the scan is skipped; an unreadable one fails.
                let row = self.fetch_paged_row(collection_name, &key)?;
                scored.extend(row.and_then(|row| self.ranked(row, query_vector, opts, &filter)));
            }
            return Ok(best_hits(scored, opts.limit));
        }
        // Resident: the stored row holds the exact vector, and the model,
        // the filter, the score and the returned document all come from that
        // one row, as a whole-document read does. The published document can
        // be a revision older than the row (a write is durable before it is
        // published), so taking any of them from it could pair one revision
        // with another's vector. A key the published state does not hold is
        // skipped; a row that cannot be read fails the search rather than
        // dropping the candidate.
        let state = self.read_state()?;
        let docs = collection(&state, collection_name)?;
        for key in candidates {
            if !docs.contains_key(&key) {
                continue;
            }
            let row = store.get_document_raw(collection_name, &key)?;
            scored.extend(row.and_then(|row| self.ranked(row, query_vector, opts, &filter)));
        }
        drop(state);
        Ok(best_hits(scored, opts.limit))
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

// The query checks are shared with the CGQL reference engine, so both refuse
// the same vectors with the same message.
pub(super) use cognigraph_core::scoring::{
    check_query_vector_length as check_query_length,
    check_query_vector_not_empty as check_query_not_empty,
};

#[cfg(test)]
#[path = "vector_rerank_tests.rs"]
mod rerank_tests;

#[cfg(test)]
#[path = "vector_revision_tests.rs"]
mod revision_tests;
