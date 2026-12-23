//! Reads of a paged store as it is published at one moment. A read that finds
//! rows through an index takes the index and the rows from the same snapshot,
//! so a batch that moves a row is seen whole or not at all, and no write has
//! to wait for the read or makes it start again.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use cognigraph_core::{CogniGraphError, Result};
use serde_json::Value;
use uuid::Uuid;

use crate::storage_snapshot::StoreSnapshot;

use super::{AdjacencyIndex, NativeBackend, NativeState};

/// The store as it was published at one moment.
pub(super) struct PagedRead<'a> {
    backend: &'a NativeBackend,
    snapshot: StoreSnapshot<'a>,
    /// The last write published by then.
    version: u64,
}

impl PagedRead<'_> {
    /// One document of that moment, without its stored vector. The document
    /// cache holds published rows, so it serves and keeps the row only while
    /// nothing newer of its collection is published.
    pub(super) fn document(&self, collection: &str, key: &str) -> Result<Option<Arc<Value>>> {
        let stored = || self.snapshot.document_sized(collection, key);
        let state = self.backend.read_state()?;
        if self.backend.collection_version(collection) <= self.version {
            return self.backend.fetch_row(&state, collection, key, stored);
        }
        drop(state);
        Ok(stored()?.map(|(doc, _)| Arc::new(self.backend.without_vector(doc))))
    }
}

impl NativeBackend {
    /// The store as `state` publishes it: a commit makes the store newer
    /// before its change is published.
    pub(super) fn published_store(&self, state: &NativeState) -> Result<StoreSnapshot<'_>> {
        let store = self.require_store()?;
        match &state.before_commit {
            Some(txn) => Ok(store.snapshot_at(txn.clone())),
            None => store.snapshot(),
        }
    }

    /// The store as it is published now, and the revision of each of
    /// `collections` in it.
    fn paged_read(&self, collections: &[&str]) -> Result<(PagedRead<'_>, Vec<Uuid>)> {
        let state = self.read_state()?;
        let revisions = collections.iter().map(|&name| {
            if !state.keys.contains_key(name) {
                return Err(CogniGraphError::CollectionNotFound(name.to_string()));
            }
            state.published.collection_revision(name)
        });
        let read = PagedRead {
            backend: self,
            snapshot: self.published_store(&state)?,
            version: self.write_version.load(Ordering::SeqCst),
        };
        Ok((read, revisions.collect::<Result<_>>()?))
    }

    /// The store as it is published now and the index of each listed edge
    /// collection in it. Builds of one collection run one at a time, each from
    /// a snapshot taken when its turn has come: a reader that waited finds what
    /// the one before it built, and an index never replaces a newer one.
    pub(super) fn paged_graph(
        &self,
        collections: &[&str],
    ) -> Result<(PagedRead<'_>, Vec<Arc<AdjacencyIndex>>)> {
        let (read, revisions) = self.paged_read(collections)?;
        let listed = collections.iter().zip(revisions);
        let cached = listed.map(|(name, revision)| self.adjacency_at(name, revision));
        if let Some(indexes) = cached.collect::<Result<Option<Vec<_>>>>()? {
            return Ok((read, indexes));
        }
        drop(read);
        self.adjacency_gates.exclusive_all(collections, || {
            let (read, revisions) = self.paged_read(collections)?;
            let listed = collections.iter().zip(revisions);
            let indexes = listed.map(|(name, revision)| {
                let cached = self.adjacency_at(name, revision)?;
                cached.map_or_else(|| self.build_adjacency_at(&read, name, revision), Ok)
            });
            let indexes = indexes.collect::<Result<_>>()?;
            Ok((read, indexes))
        })
    }

    fn adjacency_at(
        &self,
        collection: &str,
        revision: Uuid,
    ) -> Result<Option<Arc<AdjacencyIndex>>> {
        let cache = self
            .adjacency
            .read()
            .map_err(|_| CogniGraphError::BackendError("derived index lock poisoned".into()))?;
        let index = cache.get(collection);
        Ok(index.filter(|index| index.revision == revision).cloned())
    }

    fn build_adjacency_at(
        &self,
        read: &PagedRead<'_>,
        collection: &str,
        revision: Uuid,
    ) -> Result<Arc<AdjacencyIndex>> {
        let mut index = AdjacencyIndex {
            revision,
            ..Default::default()
        };
        read.snapshot.for_each_document(collection, |key, edge| {
            index.add(&key, &edge);
            Ok(())
        })?;
        self.adjacency_builds.fetch_add(1, Ordering::Relaxed);
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::AdjacencyBuild);
        let index = Arc::new(index);
        // A drop forgets the indexes of its collection once.
        let state = self.read_state()?;
        if state.keys.contains_key(collection) {
            self.adjacency
                .write()
                .map_err(|_| CogniGraphError::BackendError("derived index lock poisoned".into()))?
                .insert(collection.to_string(), index.clone());
        }
        Ok(index)
    }
}
