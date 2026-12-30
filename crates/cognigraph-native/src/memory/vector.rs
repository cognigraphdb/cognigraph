use std::collections::BTreeSet;
use std::sync::atomic::Ordering as AtomicOrdering;

use cognigraph_core::scoring::embedding_in_range;
use cognigraph_core::{CogniGraphError, Result, SearchHit, VectorSearchOpts};
use serde_json::Value;

use crate::sidecar::{SidecarEntry, VectorSidecar, partition, sidecar_path};

use super::helpers::collection;
use super::vector_filter::CanPass;
use super::{NativeBackend, VectorMode};
use crate::storage::StoreOp;
use crate::storage_rows::VectorWrite;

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
        // The index of a filter names its documents in the same state.
        let (state, named) = if self.paged() && !opts.filter.is_empty() {
            self.indexed_candidates(collection_name, &opts.filter)?
        } else {
            (self.read_state()?, None)
        };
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
        // durable before its delta is applied, and a sidecar of the store in
        // that window would hold vectors no read shows yet. Commits to other
        // collections leave it unchanged.
        let revision = state.published.collection_revision(collection_name)?;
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
                            let rows = self.published_store(&state)?;
                            rows.for_each_with_vector(collection_name, |key, doc, vector| {
                                let numbers = vector.as_ref().and_then(|v| v.numbers());
                                // Out of range rows are kept in the store but
                                // never scored.
                                if let Some(numbers) = numbers.filter(|n| embedding_in_range(n)) {
                                    entries.push(SidecarEntry::new(key, &numbers, model(&doc)));
                                }
                                Ok(())
                            })?;
                            let (dim, base, extras) = partition(entries);
                            VectorSidecar::build(&path, revision, dim, base, extras)?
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

        // From here on the search reads what this state has, whatever is
        // written meanwhile: the vectors of the view and the stored rows of
        // the snapshot. A resident filter reads the documents of the state,
        // so it keeps the lock until the candidates are found.
        let view = sidecar.view()?;
        let read = self.paged_read(&state)?;
        let can_pass = match named {
            Some(named) => CanPass::Named(named),
            None => CanPass::Any(state.document_count(collection_name).unwrap_or(0)),
        };
        let docs = match opts.filter.is_empty() || self.paged() {
            true => {
                drop(state);
                None
            }
            false => Some(state),
        };
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::IndexedRows);
        check_query_length(collection_name, query_vector.len(), view.dimensions())?;
        let candidates = match docs {
            Some(state) => {
                let docs = collection(&state, collection_name)?;
                super::vector_filter::among(&view, docs, query_vector, opts)
            }
            None if opts.filter.is_empty() => {
                super::vector_filter::nearest(&view, query_vector, opts, |_| true)
            }
            None => {
                self.paged_candidates(collection_name, &view, &read, can_pass, query_vector, opts)?
            }
        };
        self.best_of_candidates(collection_name, &read, candidates, query_vector, opts)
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
            let (key, applied) = match op {
                StoreOp::PutDocument {
                    key,
                    doc,
                    vector: VectorWrite::Kept,
                    ..
                } => (*key, sidecar.keep_row(key, model(doc))),
                StoreOp::PutDocument { key, doc, .. } => {
                    let vector = searchable(doc);
                    (
                        *key,
                        sidecar.apply_delta(key, vector.as_deref(), model(doc)),
                    )
                }
                StoreOp::DeleteDocument { key, .. } => (*key, sidecar.apply_delta(key, None, None)),
                _ => continue,
            };
            if let Err(e) = applied {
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

/// The name of the model that made the vector of `doc`.
fn model(doc: &Value) -> Option<&str> {
    doc.get("model_name")?.as_str()
}

/// The embedding of a whole document, if it has one in range.
fn searchable(doc: &Value) -> Option<Vec<f64>> {
    let vector: Vec<f64> = doc
        .get("embedding")?
        .as_array()?
        .iter()
        .map(Value::as_f64)
        .collect::<Option<_>>()?;
    // Out of range rows are kept in the store but never scored.
    embedding_in_range(&vector).then_some(vector)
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
