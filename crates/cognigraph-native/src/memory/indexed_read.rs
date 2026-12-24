//! The rows of a read that finds them through an index. They are those of the
//! state the index was read in, so a batch that moves a row is seen whole or
//! not at all: a resident read keeps the state lock until its last row, and a
//! paged one reads the store as that state published it, without the lock.

use std::ops::Deref;
use std::sync::{Arc, RwLockReadGuard};

use cognigraph_core::Result;
use serde_json::Value;

use super::paged_read::PagedRead;
use super::{NativeBackend, NativeState};

pub(super) enum Rows<'a> {
    Resident(RwLockReadGuard<'a, NativeState>),
    Paged(PagedRead<'a>),
}

/// A document as a read returns it, not copied yet.
pub(super) enum Row<'r> {
    Resident(&'r Value),
    Paged(Arc<Value>),
}

impl Deref for Row<'_> {
    type Target = Value;

    fn deref(&self) -> &Value {
        match self {
            Row::Resident(doc) => doc,
            Row::Paged(doc) => doc,
        }
    }
}

impl Row<'_> {
    pub(super) fn into_value(self) -> Value {
        match self {
            Row::Resident(doc) => doc.clone(),
            Row::Paged(doc) => Arc::unwrap_or_clone(doc),
        }
    }
}

impl Rows<'_> {
    pub(super) fn get(&self, collection: &str, key: &str) -> Result<Option<Row<'_>>> {
        Ok(match self {
            Rows::Resident(state) => state.row(collection, key).map(Row::Resident),
            Rows::Paged(read) => {
                #[cfg(test)]
                ROW_READS.set(ROW_READS.get() + 1);
                read.document(collection, key)?.map(Row::Paged)
            }
        })
    }
}

impl NativeState {
    /// A document of a resident collection.
    pub(super) fn row(&self, collection: &str, key: &str) -> Option<&Value> {
        #[cfg(test)]
        ROW_READS.set(ROW_READS.get() + 1);
        self.collections.get(collection)?.get(key)
    }
}

// Rows this thread has read by their keys.
#[cfg(test)]
thread_local! {
    pub(super) static ROW_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl NativeBackend {
    /// The rows of `state`.
    pub(super) fn rows_of<'a>(
        &'a self,
        state: RwLockReadGuard<'a, NativeState>,
    ) -> Result<Rows<'a>> {
        let rows = if self.paged() {
            let read = self.paged_read(&state)?;
            drop(state);
            Rows::Paged(read)
        } else {
            Rows::Resident(state)
        };
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::IndexedRows);
        Ok(rows)
    }
}

#[cfg(test)]
#[path = "indexed_read_tests.rs"]
mod tests;
