//! Offline repair of a store that holds a document row the JSON parser cannot
//! read, such as one nested deeper than the parser allows that an earlier
//! version wrote before the depth limit existed. Such a store fails closed:
//! a resident store does not open and a paged store fails every scan of the
//! collection. These functions run without a server: they list the unreadable
//! rows, hand out one row's stored text, and write a copy of the store without
//! one unreadable row. No row of the source store is written. A clean store
//! is opened read-only and its file is not written at all; a store a killed
//! server left open is first recovered in place, as the server's own next
//! open would recover it.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

use cognigraph_core::{CogniGraphError, Result};
use redb::{
    Database, DatabaseError, ReadOnlyDatabase, ReadTransaction, ReadableDatabase, ReadableTable,
};

use crate::storage::{DOCUMENTS, RedbStore, SEP, StoreOp, composite_key, parse_stored, store_err};

/// A stored row that cannot be parsed, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableRow {
    pub collection: String,
    pub key: String,
    /// Length of the stored text, in bytes.
    pub bytes: usize,
    pub error: String,
}

/// A store opened for offline repair, only ever read through. While it is
/// open no server can open the file, and it cannot be opened while a server
/// holds it.
pub struct OfflineStore {
    db: Handle,
}

enum Handle {
    ReadOnly(ReadOnlyDatabase),
    /// Opened for writing so that redb could recover it; still only read.
    Recovered(Database),
}

impl Handle {
    fn begin_read(&self) -> Result<ReadTransaction> {
        match self {
            Handle::ReadOnly(db) => db.begin_read(),
            Handle::Recovered(db) => db.begin_read(),
        }
        .map_err(store_err)
    }
}

impl OfflineStore {
    /// Open an existing store. A missing file is an error (nothing is
    /// created), and so is a store another process holds open. A store that
    /// needs recovery (its server was killed) is recovered in place first.
    pub fn open(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Err(CogniGraphError::ValidationError(format!(
                "{} is not a store file",
                path.display()
            )));
        }
        let refused = |error: DatabaseError| match error {
            DatabaseError::DatabaseAlreadyOpen => store_err(format!(
                "{} is open in another process; stop the server that uses it first",
                path.display()
            )),
            error => store_err(format!("{}: {error}", path.display())),
        };
        let db = match redb::Builder::new().open_read_only(path) {
            Ok(db) => Handle::ReadOnly(db),
            Err(DatabaseError::RepairAborted) => {
                Handle::Recovered(Database::open(path).map_err(refused)?)
            }
            Err(error) => return Err(refused(error)),
        };
        Ok(Self { db })
    }

    /// Whether opening recovered the store in place.
    pub fn recovered(&self) -> bool {
        matches!(self.db, Handle::Recovered(_))
    }

    /// Every document row that cannot be parsed, in key order.
    pub fn unreadable_rows(&self) -> Result<Vec<UnreadableRow>> {
        let txn = self.db.begin_read()?;
        let documents = match txn.open_table(DOCUMENTS) {
            Ok(table) => table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(error) => return Err(store_err(error)),
        };
        let mut rows = Vec::new();
        for entry in documents.iter().map_err(store_err)? {
            let (composite, json) = entry.map_err(store_err)?;
            if let Err(error) = serde_json::from_str::<serde_json::Value>(json.value()) {
                let (collection, key) = split(composite.value());
                rows.push(UnreadableRow {
                    collection,
                    key,
                    bytes: json.value().len(),
                    error: error.to_string(),
                });
            }
        }
        Ok(rows)
    }

    /// The stored text of one row, readable or not; `None` when absent.
    pub fn raw_row(&self, collection: &str, key: &str) -> Result<Option<String>> {
        let txn = self.db.begin_read()?;
        let documents = match txn.open_table(DOCUMENTS) {
            Ok(table) => table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(error) => return Err(store_err(error)),
        };
        Ok(documents
            .get(composite_key(collection, key).as_str())
            .map_err(store_err)?
            .map(|json| json.value().to_string()))
    }

    /// Write into `target` — an existing, empty file the caller created — a
    /// copy of the store at `source` (this store's file) without the row
    /// `collection/key` and without the index entries that name it. Only an
    /// unreadable row can be removed this way; a readable one is refused, and
    /// so is an absent one. The removal is one commit, so the copy's revision
    /// moves and its derivatives rebuild.
    pub fn write_without(
        &self,
        source: &Path,
        target: &Path,
        collection: &str,
        key: &str,
    ) -> Result<()> {
        let Some(json) = self.raw_row(collection, key)? else {
            return Err(CogniGraphError::DocumentNotFound {
                collection: collection.to_string(),
                key: key.to_string(),
            });
        };
        if parse_stored(&composite_key(collection, key), &json).is_ok() {
            return Err(CogniGraphError::ValidationError(format!(
                "stored document `{collection}/{key}` can be read; remove it through the API instead"
            )));
        }
        copy_into(source, target).map_err(|e| store_err(format!("{}: {e}", target.display())))?;
        let copy = RedbStore::open_with_page_cache(target, None)?;
        let entries = copy.index_entries_naming(collection, key)?;
        let mut ops: Vec<StoreOp<'_>> = entries
            .iter()
            .map(|(index, value_key)| StoreOp::DeleteIndexEntry {
                collection,
                index,
                value_key,
            })
            .collect();
        ops.push(StoreOp::DeleteDocument { collection, key });
        copy.apply(&ops)?;
        Ok(())
    }
}

fn split(composite: &str) -> (String, String) {
    let (collection, key) = composite.split_once(SEP).unwrap_or((composite, ""));
    (collection.to_string(), key.to_string())
}

/// Copy the bytes of `source` into the existing file `target`, keeping the
/// target's own permissions, and make them durable.
fn copy_into(source: &Path, target: &Path) -> io::Result<()> {
    let mut from = File::open(source)?;
    let mut to = OpenOptions::new().write(true).truncate(true).open(target)?;
    io::copy(&mut from, &mut to)?;
    to.sync_all()
}
