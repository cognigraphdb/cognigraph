//! One read transaction of the store, for a caller that must read several
//! rows of the same revision: every read through it sees the store as it
//! was when it was taken, whatever commits after.

use std::ops::Bound;
use std::sync::Arc;

use cognigraph_core::{FieldPredicate, PredicateSet, Result};
use redb::{ReadableDatabase, ReadableTable};
use serde_json::Value;
use uuid::Uuid;

use crate::row_form::{Form, parse_read_sized};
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
        self.row(collection, key, parse_stored)
    }

    /// One document as reads return it, and its length as JSON text.
    pub(crate) fn read_document(
        &self,
        collection: &str,
        key: &str,
    ) -> Result<Option<(Value, usize)>> {
        self.row(collection, key, parse_read_sized)
    }

    fn row<T>(
        &self,
        collection: &str,
        key: &str,
        parse: impl FnOnce(&str, &str) -> Result<T>,
    ) -> Result<Option<T>> {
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
            Some(guard) => Ok(Some(parse(&composite, guard.value())?)),
            None => Ok(None),
        }
    }

    /// Range-scan one collection with limit/offset applied mid-scan; the
    /// documents are as reads return them.
    pub(crate) fn scan_page(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let table = self.txn.open_table(DOCUMENTS).map_err(store_err)?;
        let start = format!("{collection}{SEP}");
        let end = format!("{collection}\u{1}");
        table
            .range(start.as_str()..end.as_str())
            .map_err(store_err)?
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .map(|entry| {
                let (key, value) = entry.map_err(store_err)?;
                Form::Read.parse(key.value(), value.value())
            })
            .collect()
    }

    /// Range-scan one collection strictly after a document key. The redb
    /// table is ordered by `collection NUL key`, so this maps directly to a
    /// primary-key cursor without walking the skipped prefix. The documents
    /// are as reads return them.
    pub(crate) fn scan_after_key(
        &self,
        collection: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Value>> {
        let table = self.txn.open_table(DOCUMENTS).map_err(store_err)?;
        let start = after_key.map_or_else(
            || format!("{collection}{SEP}"),
            |key| composite_key(collection, key),
        );
        let end = format!("{collection}\u{1}");
        let lower = if after_key.is_some() {
            Bound::Excluded(start.as_str())
        } else {
            Bound::Included(start.as_str())
        };
        table
            .range((lower, Bound::Excluded(end.as_str())))
            .map_err(store_err)?
            .take(limit)
            .map(|entry| {
                let (key, value) = entry.map_err(store_err)?;
                Form::Read.parse(key.value(), value.value())
            })
            .collect()
    }

    /// Filter one collection while walking the redb range, retaining only the
    /// requested post-filter page. Like [`Self::for_each_document`], this
    /// never materializes every document in the collection before applying a
    /// selective predicate or limit. The documents are as reads return them,
    /// and the predicates see the same.
    pub(crate) fn scan_filtered(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let table = self.txn.open_table(DOCUMENTS).map_err(store_err)?;
        let start = format!("{collection}{SEP}");
        let end = format!("{collection}\u{1}");
        let offset = offset.unwrap_or(0);
        let limit = limit.unwrap_or(usize::MAX);
        let mut matched = 0usize;
        let mut rows = Vec::new();

        if limit == 0 {
            return Ok(rows);
        }
        let prepared = PredicateSet::new(predicates);
        for entry in table
            .range(start.as_str()..end.as_str())
            .map_err(store_err)?
        {
            let (key, value) = entry.map_err(store_err)?;
            let document = Form::Read.parse(key.value(), value.value())?;
            if !prepared.matches(&document) {
                continue;
            }
            if matched < offset {
                matched = matched.saturating_add(1);
                continue;
            }
            rows.push(document);
            if rows.len() == limit {
                break;
            }
        }
        Ok(rows)
    }

    /// Visit every document of `collection` in key order, one row at a
    /// time, so a caller never holds the collection.
    pub(crate) fn for_each_document(
        &self,
        collection: &str,
        form: Form,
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
            visit(doc_key, form.parse(key.value(), value.value())?)?;
        }
        Ok(())
    }
}
