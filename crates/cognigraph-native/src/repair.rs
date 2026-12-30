//! Offline repair of a store that holds a document row the JSON parser cannot
//! read, such as one nested deeper than the parser allows that an earlier
//! version wrote before the depth limit existed. Such a store fails closed:
//! a resident store does not open and a paged store fails every scan of the
//! collection. These functions run without a server: they list the unreadable
//! rows and the rows that share a value under a unique index, hand out one
//! row's stored text, and write a copy of the store without one unreadable
//! row. No row of the source store is written. A clean store
//! is opened read-only and its file is not written at all; a store a killed
//! server left open is first recovered in place, as the server's own next
//! open would recover it. A store of an earlier format is read as it is; only
//! the copy is of the current one.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

use cognigraph_core::{CogniGraphError, IndexDef, Result};
use redb::{
    Database, DatabaseError, ReadOnlyDatabase, ReadTransaction, ReadableDatabase, ReadableTable,
};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::UniqueConflict;
use crate::memory::{reads_marker, value_key};
use crate::storage::{
    DOCUMENTS, INDEXES, RedbStore, SEP, StoreOp, composite_key, parse_stored, store_err,
};
use crate::storage_rows::{VECTORS, Vectors, find_vector, with_vector, write_whole};

/// A stored document that cannot be read, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableRow {
    pub collection: String,
    pub key: String,
    /// Length of its stored text, in bytes, without a vector that is stored
    /// apart.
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

    pub(crate) fn begin_read(&self) -> Result<ReadTransaction> {
        self.db.begin_read()
    }

    /// Whether opening recovered the store in place.
    pub fn recovered(&self) -> bool {
        matches!(self.db, Handle::Recovered(_))
    }

    /// The collections that have a document, in the order of their names.
    pub fn collections_with_documents(&self) -> Result<Vec<String>> {
        let txn = self.db.begin_read()?;
        let documents = match txn.open_table(DOCUMENTS) {
            Ok(table) => table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(error) => return Err(store_err(error)),
        };
        let mut names = Vec::new();
        let mut from = String::new();
        // From the first document of each collection to that of the next.
        while let Some(entry) = documents.range(from.as_str()..).map_err(store_err)?.next() {
            let (name, _) = split(entry.map_err(store_err)?.0.value());
            from = format!("{name}\u{1}");
            names.push(name);
        }
        Ok(names)
    }

    /// Every document whose row cannot be parsed or whose vector cannot be
    /// read, in key order.
    pub fn unreadable_rows(&self) -> Result<Vec<UnreadableRow>> {
        let txn = self.db.begin_read()?;
        let documents = match txn.open_table(DOCUMENTS) {
            Ok(table) => table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(error) => return Err(store_err(error)),
        };
        let mut vectors = Vectors::open_if_apart(&txn, None)?;
        let mut rows = Vec::new();
        for entry in documents.iter().map_err(store_err)? {
            let (composite, json) = entry.map_err(store_err)?;
            if let Err(error) = whole(composite.value(), json.value(), &mut vectors)? {
                let (collection, key) = split(composite.value());
                rows.push(UnreadableRow {
                    collection,
                    key,
                    bytes: json.value().len(),
                    error,
                });
            }
        }
        Ok(rows)
    }

    /// Every set of rows that share a value under a unique index, by
    /// collection, index and key. An earlier version could write such rows
    /// (a unique index over `embedding` built without the existing vectors
    /// admitted duplicates of them); the server opens such a store, logs the
    /// rows and refuses another duplicate, but cannot choose which row keeps
    /// the value. Every unique index is read, from the stored rows: a row
    /// the parser cannot read is left to [`Self::unreadable_rows`], a sparse
    /// index leaves out the rows it exempts, and an index over the `_vector`
    /// read marker, which holds nothing, is skipped.
    pub fn shared_unique_values(&self) -> Result<Vec<UniqueConflict>> {
        let txn = self.db.begin_read()?;
        let indexes = match txn.open_table(INDEXES) {
            Ok(table) => table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(error) => return Err(store_err(error)),
        };
        let mut unique: BTreeMap<String, Vec<IndexDef>> = BTreeMap::new();
        for entry in indexes.iter().map_err(store_err)? {
            let (composite, json) = entry.map_err(store_err)?;
            let (collection, _) = split(composite.value());
            let def: IndexDef = serde_json::from_str(json.value()).map_err(|error| {
                store_err(format!(
                    "index definition `{}` cannot be read: {error}",
                    composite.value().replace(SEP, "/")
                ))
            })?;
            if def.unique && !reads_marker(&def) {
                unique.entry(collection).or_default().push(def);
            }
        }
        let documents = match txn.open_table(DOCUMENTS) {
            Ok(table) => table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(error) => return Err(store_err(error)),
        };
        let mut shared = Vec::new();
        for (collection, defs) in unique {
            // Per index: digest of the value -> keys holding it. A digest
            // keeps a long value (a whole embedding) out of memory.
            let mut holders: Vec<HashMap<[u8; 32], Vec<String>>> = vec![HashMap::new(); defs.len()];
            let mut vectors = Vectors::open_if_apart(&txn, Some(&collection))?;
            let prefix = format!("{collection}{SEP}");
            let end = format!("{collection}\u{1}");
            for entry in documents
                .range(prefix.as_str()..end.as_str())
                .map_err(store_err)?
            {
                let (composite, json) = entry.map_err(store_err)?;
                let Ok(doc) = whole(composite.value(), json.value(), &mut vectors)? else {
                    continue;
                };
                let (_, key) = split(composite.value());
                for (def, held) in defs.iter().zip(holders.iter_mut()) {
                    if let Some(value) = value_key(def, &doc) {
                        let digest: [u8; 32] = Sha256::digest(value.as_bytes()).into();
                        held.entry(digest).or_default().push(key.clone());
                    }
                }
            }
            for (def, held) in defs.iter().zip(holders) {
                // Keys arrive in key order: the scan reads the collection in order.
                for (_, keys) in held {
                    if keys.len() > 1 {
                        shared.push(UniqueConflict {
                            collection: collection.clone(),
                            index: def.resolved_name(),
                            keys,
                        });
                    }
                }
            }
        }
        shared.sort_by(|a, b| {
            (&a.collection, &a.index, &a.keys).cmp(&(&b.collection, &b.index, &b.keys))
        });
        Ok(shared)
    }

    /// The text of one stored document, readable or not; `None` when absent.
    /// It has the vector in it, unless that or the rest cannot be read: then
    /// it is the text of the document's row.
    pub fn raw_row(&self, collection: &str, key: &str) -> Result<Option<String>> {
        Ok(self.row(collection, key)?.map(|(text, _)| text))
    }

    /// The text of one document, and whether it can be read.
    fn row(&self, collection: &str, key: &str) -> Result<Option<(String, bool)>> {
        let txn = self.db.begin_read()?;
        let documents = match txn.open_table(DOCUMENTS) {
            Ok(table) => table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(error) => return Err(store_err(error)),
        };
        let composite = composite_key(collection, key);
        let Some(json) = documents.get(composite.as_str()).map_err(store_err)? else {
            return Ok(None);
        };
        let stored = || json.value().to_string();
        let vectors = match txn.open_table(VECTORS) {
            Ok(table) => table,
            // An earlier format, which has the vector in the text.
            Err(redb::TableError::TableDoesNotExist(_)) => {
                let readable = parse_stored(&composite, json.value()).is_ok();
                return Ok(Some((stored(), readable)));
            }
            Err(error) => return Err(store_err(error)),
        };
        let vector = vectors.get(composite.as_str()).map_err(store_err)?;
        let vector = vector.as_ref().map(|bytes| bytes.value());
        let mut text = Vec::new();
        let written = parse_stored(&composite, json.value())
            .and_then(|_| write_whole(&mut text, &composite, json.value(), vector));
        Ok(Some(match written {
            Ok(()) => (String::from_utf8(text).map_err(store_err)?, true),
            Err(_) => (stored(), false),
        }))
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
        let Some((_, readable)) = self.row(collection, key)? else {
            return Err(CogniGraphError::DocumentNotFound {
                collection: collection.to_string(),
                key: key.to_string(),
            });
        };
        if readable {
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

/// The whole document of a row, or what keeps it from being read. `vectors` are
/// those of the store, when its format keeps them apart; the rows are asked
/// for in the order of their keys.
fn whole(
    composite: &str,
    text: &str,
    vectors: &mut Option<Vectors>,
) -> Result<std::result::Result<Value, String>> {
    let doc = match serde_json::from_str(text) {
        Ok(doc) => doc,
        Err(error) => return Ok(Err(error.to_string())),
    };
    let Some(vectors) = vectors else {
        return Ok(Ok(doc));
    };
    let bytes = vectors.of(composite)?;
    let vector = find_vector(&doc, bytes.as_ref().map(|bytes| bytes.value()));
    Ok(match vector {
        Ok(vector) => Ok(with_vector(doc, vector.as_ref())),
        Err(problem) => Err(format!("its vector cannot be read: {problem}")),
    })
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
