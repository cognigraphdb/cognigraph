//! The adjacency index of each edge collection that was read, kept as the
//! published state has the collection.
//!
//! The first read builds the index. From then on each commit leaves the edges
//! it wrote beside the index, under the state write lock, and the next read
//! puts them in. So a write costs a note of its edges whoever reads, a read
//! costs what was written since the one before it, and nothing is built again
//! unless so much was written that a build is cheaper.
//!
//! A build of a paged collection reads its rows without the state lock. The
//! commits that overtake it are kept in the same way and are put in when it is
//! done.

use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLockReadGuard, RwLockWriteGuard};
use std::{collections::HashMap, mem};

use cognigraph_core::{CogniGraphError, Result};

use crate::row_form::Form;
use crate::storage::StoreOp;
use crate::storage_snapshot::StoreSnapshot;

use super::adjacency::{AdjacencyIndex, EdgeChange};
use super::derived::UNLOCKED_BUILD_ATTEMPTS;
use super::helpers::collection;
use super::{NativeBackend, NativeState};

/// Edges written during a build that are kept for it. With more the build is
/// given up, so that a build no one waits for keeps no bulk load in memory.
const MOST_DURING_BUILD: usize = 1_000_000;

/// The index of one collection and the writes it does not have yet.
#[derive(Default)]
pub(super) struct Kept {
    /// `None` while it is built.
    index: Option<Arc<AdjacencyIndex>>,
    /// The writes published since, the oldest first.
    changes: Vec<EdgeChange>,
}

pub(super) type KeptIndexes = HashMap<String, Kept>;

impl Kept {
    fn new(index: AdjacencyIndex) -> Self {
        Self {
            index: Some(Arc::new(index)),
            changes: Vec::new(),
        }
    }

    /// Whether the writes are too many to keep: past a small part of the
    /// collection a build costs less, and it does not hold writers up.
    fn overtaken(&self) -> bool {
        let most = match &self.index {
            Some(index) => 1000 + index.len() / 8,
            None => MOST_DURING_BUILD,
        };
        self.changes.len() > most
    }
}

impl NativeBackend {
    fn kept_indexes(&self) -> Result<RwLockWriteGuard<'_, KeptIndexes>> {
        let poisoned = |_| CogniGraphError::BackendError("derived index lock poisoned".into());
        self.adjacency.write().map_err(poisoned)
    }

    /// Note the edges a commit wrote. Every commit does, under the state write
    /// lock, together with its publication; a dropped collection loses its
    /// index with its other derivatives.
    pub(super) fn adjacency_after_commit(&self, ops: &[StoreOp<'_>]) {
        let Ok(mut kept) = self.kept_indexes() else {
            return;
        };
        if kept.is_empty() {
            return;
        }
        for op in ops {
            let (name, change) = match op {
                StoreOp::PutDocument {
                    collection,
                    key,
                    doc,
                    ..
                } if kept.contains_key(*collection) => (*collection, EdgeChange::put(key, doc)),
                StoreOp::DeleteDocument { collection, key } => {
                    (*collection, EdgeChange::delete(key))
                }
                _ => continue,
            };
            if let Some(kept) = kept.get_mut(name) {
                kept.changes.push(change);
            }
        }
        kept.retain(|_, kept| !kept.overtaken());
    }

    /// The index of `name` as the state the caller holds has the collection;
    /// `None` when there is none yet.
    fn kept_adjacency(
        &self,
        state: &NativeState,
        name: &str,
    ) -> Result<Option<Arc<AdjacencyIndex>>> {
        if state.document_count(name).is_none() {
            return Err(CogniGraphError::CollectionNotFound(name.to_string()));
        }
        let poisoned = |_| CogniGraphError::BackendError("derived index lock poisoned".into());
        match self.adjacency.read().map_err(poisoned)?.get(name) {
            Some(kept) if kept.changes.is_empty() => return Ok(kept.index.clone()),
            Some(kept) if kept.index.is_some() => {}
            _ => return Ok(None),
        }
        // No write comes in between: the caller holds the state lock.
        let mut kept = self.kept_indexes()?;
        Ok(kept.get_mut(name).and_then(|kept| {
            let index = kept.index.as_mut()?;
            if !kept.changes.is_empty() {
                Arc::make_mut(index).apply(mem::take(&mut kept.changes));
            }
            Some(index.clone())
        }))
    }

    /// The state lock together with the index of each of `names` as the state
    /// under it has them: what a read finds through the indexes and the rows it
    /// then reads are of one moment.
    pub(super) fn read_with_adjacency(
        &self,
        names: &[&str],
    ) -> Result<(RwLockReadGuard<'_, NativeState>, Vec<Arc<AdjacencyIndex>>)> {
        let mut tries = 0;
        loop {
            let state = self.read_state()?;
            let mut indexes = Vec::with_capacity(names.len());
            let mut missing = Vec::new();
            for &name in names {
                match self.kept_adjacency(&state, name)? {
                    Some(index) => indexes.push(index),
                    // A build that is always overtaken ends under the lock.
                    None if tries == UNLOCKED_BUILD_ATTEMPTS => {
                        indexes.push(self.build_adjacency_locked(&state, name)?);
                    }
                    None => missing.push(name),
                }
            }
            if missing.is_empty() {
                return Ok((state, indexes));
            }
            drop(state);
            for name in missing {
                self.build_adjacency(name)?;
            }
            tries += 1;
        }
    }

    /// Tests: the index of a collection as it is now.
    #[cfg(test)]
    pub(super) fn adjacency_index(&self, name: &str) -> Result<Arc<AdjacencyIndex>> {
        Ok(self.read_with_adjacency(&[name])?.1.remove(0))
    }

    /// Build the index of `name` unless there is one. Builds of a collection
    /// run one at a time, and a reader that waited finds the one before it.
    fn build_adjacency(&self, name: &str) -> Result<()> {
        self.adjacency_gates.exclusive(name, || {
            let state = self.read_state()?;
            if self.kept_adjacency(&state, name)?.is_some() {
                return Ok(());
            }
            if !self.paged() {
                self.build_adjacency_locked(&state, name)?;
                drop(state);
                #[cfg(test)]
                self.pause_paged_test(super::paged_tests::PausePoint::AdjacencyBuild);
                return Ok(());
            }
            let rows = self.published_store(&state)?;
            // From here on commits are kept for the index.
            self.kept_indexes()?
                .insert(name.to_string(), Kept::default());
            let edges = state.document_count(name).unwrap_or(0);
            drop(state);
            let mut index = AdjacencyIndex::with_room_for(edges);
            let read = add_stored_edges(&mut index, &rows, name);
            if read.is_ok() {
                self.adjacency_builds.fetch_add(1, Ordering::Relaxed);
                #[cfg(test)]
                self.pause_paged_test(super::paged_tests::PausePoint::AdjacencyBuild);
            }
            let mut kept = self.kept_indexes()?;
            // Gone when the collection was dropped or the commits were too
            // many; not empty when a reader built it under the lock.
            let waiting = kept.get(name).is_some_and(|kept| kept.index.is_none());
            match read {
                Ok(()) if waiting => {
                    let kept = kept.get_mut(name).expect("it is waiting for this build");
                    kept.index = Some(Arc::new(index));
                }
                Err(_) if waiting => drop(kept.remove(name)),
                _ => {}
            }
            read
        })
    }

    /// Build the index of `name` under the state lock the caller holds.
    fn build_adjacency_locked(
        &self,
        state: &NativeState,
        name: &str,
    ) -> Result<Arc<AdjacencyIndex>> {
        let edges = state.document_count(name).unwrap_or(0);
        let mut index = AdjacencyIndex::with_room_for(edges);
        if self.paged() {
            add_stored_edges(&mut index, &self.published_store(state)?, name)?;
        } else {
            for (key, edge) in collection(state, name)? {
                index.add(key, edge);
            }
        }
        self.adjacency_builds.fetch_add(1, Ordering::Relaxed);
        let kept = Kept::new(index);
        let index = kept.index.clone().expect("a built index");
        self.kept_indexes()?.insert(name.to_string(), kept);
        Ok(index)
    }
}

/// Puts every edge of the collection `name` in `rows` into `index`.
fn add_stored_edges(
    index: &mut AdjacencyIndex,
    rows: &StoreSnapshot<'_>,
    name: &str,
) -> Result<()> {
    rows.for_each_document(name, Form::Read, |key, edge| {
        index.add(&key, &edge);
        Ok(())
    })
}

#[cfg(test)]
#[path = "adjacency_upkeep_tests.rs"]
mod tests;
