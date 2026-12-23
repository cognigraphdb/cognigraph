//! One read transaction of the store, for a caller that must read several
//! rows of the same revision: every read through it sees the store as it
//! was when it was taken, whatever commits after.

use std::sync::Arc;

use cognigraph_core::Result;
use redb::{ReadableDatabase, ReadableTable};
use serde_json::Value;
use uuid::Uuid;

use crate::storage::{DOCUMENTS, RedbStore, composite_key, parse_stored, revision_in, store_err};

const SEP: char = '\u{0}';

pub(crate) struct StoreSnapshot<'a> {
    #[cfg_attr(not(test), allow(dead_code))]
    store: &'a RedbStore,
    txn: Arc<redb::ReadTransaction>,
}

impl RedbStore {
    /// A snapshot of the store as it is now.
    pub(crate) fn snapshot(&self) -> Result<StoreSnapshot<'_>> {
        let txn = self.db.begin_read().map_err(store_err)?;
        Ok(self.snapshot_at(Arc::new(txn)))
    }

    /// The snapshot a read transaction taken earlier holds.
    pub(crate) fn snapshot_at(&self, txn: Arc<redb::ReadTransaction>) -> StoreSnapshot<'_> {
        StoreSnapshot { store: self, txn }
    }
}

impl StoreSnapshot<'_> {
    /// The collection's revision in this snapshot, or the store-wide
    /// revision for a collection the store does not hold.
    pub(crate) fn collection_revision(&self, collection: &str) -> Result<Uuid> {
        revision_in(&self.txn, collection)
    }

    pub(crate) fn transaction(&self) -> Arc<redb::ReadTransaction> {
        self.txn.clone()
    }

    /// One document row as stored, `embedding` included.
    pub(crate) fn document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        Ok(self.document_sized(collection, key)?.map(|(doc, _)| doc))
    }

    /// The same with the length of its stored JSON text.
    pub(crate) fn document_sized(
        &self,
        collection: &str,
        key: &str,
    ) -> Result<Option<(Value, usize)>> {
        #[cfg(test)]
        {
            self.store
                .row_reads
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.store.injected_read_failure(collection, key)?;
        }
        let table = self.txn.open_table(DOCUMENTS).map_err(store_err)?;
        let composite = composite_key(collection, key);
        match table.get(composite.as_str()).map_err(store_err)? {
            Some(guard) => Ok(Some((
                parse_stored(&composite, guard.value())?,
                guard.value().len(),
            ))),
            None => Ok(None),
        }
    }

    /// Visit every document of `collection` in key order, one row at a
    /// time, so a caller never holds the collection.
    pub(crate) fn for_each_document(
        &self,
        collection: &str,
        mut visit: impl FnMut(String, Value) -> Result<()>,
    ) -> Result<()> {
        #[cfg(test)]
        self.store
            .document_scans
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let table = self.txn.open_table(DOCUMENTS).map_err(store_err)?;
        let start = format!("{collection}{SEP}");
        let end = format!("{collection}\u{1}");
        for entry in table
            .range(start.as_str()..end.as_str())
            .map_err(store_err)?
        {
            let (key, value) = entry.map_err(store_err)?;
            let doc_key = key
                .value()
                .split_once(SEP)
                .map(|(_, k)| k.to_string())
                .unwrap_or_default();
            #[cfg(test)]
            self.store.injected_read_failure(collection, &doc_key)?;
            visit(doc_key, parse_stored(key.value(), value.value())?)?;
        }
        Ok(())
    }
}
