//! Reads of a paged store as it is published at one moment. A read that finds
//! rows through an index takes the rows from the store of that moment, so a
//! batch that moves a row is seen whole or not at all, and no write has to wait
//! for the read or makes it start again.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use cognigraph_core::{CogniGraphError, Result};
use serde_json::Value;

use crate::storage_snapshot::StoreSnapshot;

use super::{NativeBackend, NativeState};

/// The store as it was published at one moment. A resident store with its
/// vectors in a sidecar has rows to read there too.
pub(super) struct PagedRead<'a> {
    backend: &'a NativeBackend,
    snapshot: StoreSnapshot<'a>,
    /// The last write published by then.
    version: u64,
}

impl PagedRead<'_> {
    /// One document of that moment as stored, with its vector.
    pub(super) fn stored(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.snapshot.document(collection, key)
    }

    pub(super) fn snapshot(&self) -> &StoreSnapshot<'_> {
        &self.snapshot
    }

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

    /// The same for a read of one collection, which must exist.
    pub(super) fn published_rows(
        &self,
        state: &NativeState,
        collection: &str,
    ) -> Result<StoreSnapshot<'_>> {
        if !state.collection_types.contains_key(collection) {
            return Err(CogniGraphError::CollectionNotFound(collection.to_string()));
        }
        self.published_store(state)
    }

    /// The same as it is published now.
    pub(super) fn published_collection(&self, collection: &str) -> Result<StoreSnapshot<'_>> {
        self.published_rows(&*self.read_state()?, collection)
    }

    /// Reads of the store as the state the caller holds publishes it, for the
    /// time after the caller gives up that state.
    pub(super) fn paged_read(&self, state: &NativeState) -> Result<PagedRead<'_>> {
        Ok(PagedRead {
            backend: self,
            snapshot: self.published_store(state)?,
            version: self.write_version.load(Ordering::SeqCst),
        })
    }
}
