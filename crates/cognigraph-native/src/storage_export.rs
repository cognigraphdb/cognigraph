//! A snapshot export read from one redb read transaction and written out in
//! chunks. The transaction is a consistent view of the store at the moment
//! the export starts; no state lock is taken, so writers proceed while the
//! chunks are consumed, and one document at a time gets its vector back, so
//! memory is bounded by one chunk and one document.
//!
//! Collections are written in name order, each with its type and index
//! definitions before its documents. A collection with documents but no
//! type row is written as a document collection, as `load` treats it. A
//! definition over the `_vector` read marker, which a store written before
//! v2.9.45 can hold, is left out: it holds nothing and answers nothing, and
//! no release accepts it as a declaration, so an export carrying it would
//! not import.

use std::collections::HashMap;
use std::iter::Peekable;

use cognigraph_core::snapshot::{CHUNK_BYTES, DocumentFilter};
use cognigraph_core::{CollectionType, IndexDef, Result};
use redb::{ReadableDatabase, ReadableTable};
use serde_json::Value;

use crate::memory::reads_marker;
use crate::storage::{
    COLLECTIONS, DOCUMENTS, INDEXES, RedbStore, SEP, collection_type_from_u8, store_err,
};
use crate::storage_rows::{Vectors, whole, write_whole};

type Documents = redb::OwnedRange<&'static str, &'static str>;

pub(crate) struct StoreChunks {
    typed: Peekable<std::vec::IntoIter<(String, CollectionType)>>,
    indexes: HashMap<String, Vec<Value>>,
    documents: Peekable<Documents>,
    vectors: Vectors,
    /// The collection whose `documents` object is open.
    current: Option<String>,
    first_collection: bool,
    first_document: bool,
    buf: Vec<u8>,
    finished: bool,
    /// Documents it refuses are not written; only those of its collections are
    /// parsed to decide.
    filter: Option<DocumentFilter>,
}

impl RedbStore {
    pub(crate) fn export_chunks(&self, filter: Option<DocumentFilter>) -> Result<StoreChunks> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let mut typed = Vec::new();
        for entry in txn
            .open_table(COLLECTIONS)
            .map_err(store_err)?
            .iter()
            .map_err(store_err)?
        {
            let (name, tag) = entry.map_err(store_err)?;
            typed.push((
                name.value().to_string(),
                collection_type_from_u8(tag.value())?,
            ));
        }
        let mut indexes: HashMap<String, Vec<Value>> = HashMap::new();
        for entry in txn
            .open_table(INDEXES)
            .map_err(store_err)?
            .iter()
            .map_err(store_err)?
        {
            let (key, definition) = entry.map_err(store_err)?;
            let Some((collection, _)) = key.value().split_once(SEP) else {
                return Err(store_err(format!("malformed index key `{}`", key.value())));
            };
            let definition: Value = serde_json::from_str(definition.value()).map_err(store_err)?;
            if obsolete(&definition) {
                continue;
            }
            indexes
                .entry(collection.to_string())
                .or_default()
                .push(definition);
        }
        let documents = txn
            .open_table(DOCUMENTS)
            .map_err(store_err)?
            .range_owned(..)
            .map_err(store_err)?
            .peekable();
        Ok(StoreChunks {
            typed: typed.into_iter().peekable(),
            indexes,
            documents,
            vectors: Vectors::open(&txn, None)?,
            current: None,
            first_collection: true,
            first_document: true,
            buf: br#"{"collections":{"#.to_vec(),
            finished: false,
            filter,
        })
    }
}

impl StoreChunks {
    /// The collection of the next stored document, if any.
    fn next_document_collection(&mut self) -> Result<Option<String>> {
        match self.documents.peek() {
            None => Ok(None),
            Some(Ok((key, _))) => {
                let composite = key.value();
                match composite.split_once(SEP) {
                    Some((collection, _)) => Ok(Some(collection.to_string())),
                    None => Err(store_err(format!("malformed document key `{composite}`"))),
                }
            }
            Some(Err(_)) => match self.documents.next() {
                Some(Err(error)) => Err(store_err(error)),
                _ => unreachable!("peeked an error"),
            },
        }
    }

    fn write_document(&mut self) -> Result<()> {
        let (key, text) = match self.documents.next() {
            Some(entry) => entry.map_err(store_err)?,
            None => return Ok(()),
        };
        let composite = key.value();
        let (collection, document_key) = composite.split_once(SEP).unwrap_or(("", composite));
        let vector = self.vectors.of(composite)?;
        let vector = vector.as_ref().map(|bytes| bytes.value());
        if let Some(filter) = &self.filter
            && filter.applies_to(collection)
        {
            let document = whole(composite, text.value(), vector)?;
            if !filter.keeps(collection, document_key, &document) {
                return Ok(());
            }
        }
        if !self.first_document {
            self.buf.push(b',');
        }
        self.first_document = false;
        serde_json::to_writer(&mut self.buf, document_key).map_err(store_err)?;
        self.buf.push(b':');
        write_whole(&mut self.buf, composite, text.value(), vector)
    }

    fn open(&mut self, name: String, collection_type: CollectionType) -> Result<()> {
        if !self.first_collection {
            self.buf.push(b',');
        }
        self.first_collection = false;
        serde_json::to_writer(&mut self.buf, &name).map_err(store_err)?;
        self.buf.extend_from_slice(match collection_type {
            CollectionType::Edge => br#":{"type":"edge""#.as_slice(),
            CollectionType::Document => br#":{"type":"document""#.as_slice(),
        });
        if let Some(definitions) = self.indexes.remove(&name) {
            self.buf.extend_from_slice(br#","indexes":"#);
            serde_json::to_writer(&mut self.buf, &definitions).map_err(store_err)?;
        }
        self.buf.extend_from_slice(br#","documents":{"#);
        self.current = Some(name);
        self.first_document = true;
        Ok(())
    }

    /// Fill the buffer up to a chunk; `Ok(true)` once the snapshot is closed.
    fn fill(&mut self) -> Result<bool> {
        while self.buf.len() < CHUNK_BYTES {
            let next = self.next_document_collection()?;
            if let Some(current) = &self.current {
                if next.as_deref() == Some(current.as_str()) {
                    self.write_document()?;
                } else {
                    self.buf.extend_from_slice(b"}}");
                    self.current = None;
                }
                continue;
            }
            let typed = self.typed.peek().map(|(name, _)| name.clone());
            match (typed, next) {
                (Some(typed), next) if next.as_ref().is_none_or(|next| typed <= *next) => {
                    let (name, collection_type) = self.typed.next().expect("peeked");
                    self.open(name, collection_type)?;
                }
                (_, Some(next)) => self.open(next, CollectionType::Document)?,
                (None, None) => {
                    self.buf.extend_from_slice(b"}}");
                    return Ok(true);
                }
                (Some(_), None) => unreachable!("covered by the first arm"),
            }
        }
        Ok(false)
    }
}

impl Iterator for StoreChunks {
    type Item = Result<Vec<u8>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        match self.fill() {
            Ok(done) => {
                self.finished = done;
                Some(Ok(std::mem::take(&mut self.buf)))
            }
            Err(error) => {
                self.finished = true;
                Some(Err(error))
            }
        }
    }
}

/// Whether a stored definition reads the `_vector` read marker.
fn obsolete(definition: &Value) -> bool {
    serde_json::from_value::<IndexDef>(definition.clone()).is_ok_and(|def| reads_marker(&def))
}

#[cfg(test)]
#[path = "storage_export_tests.rs"]
mod tests;
