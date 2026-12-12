//! redb-backed durable storage for the native backend.
//!
//! Storage model: memory-primary, redb-durable — see
//! `docs/architecture/native-storage.md`. One write transaction per backend
//! operation, committed before the in-memory state is mutated.

use std::collections::HashMap;
use std::ops::Bound;
use std::path::Path;

use cognigraph_core::{CogniGraphError, CollectionType, FieldPredicate, PredicateSet, Result};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde_json::Value;
use uuid::Uuid;

const META: TableDefinition<'_, &str, u32> = TableDefinition::new("meta");
pub(crate) const COLLECTIONS: TableDefinition<'_, &str, u8> = TableDefinition::new("collections");
pub(crate) const DOCUMENTS: TableDefinition<'_, &str, &str> = TableDefinition::new("documents");
const IDENTITY: TableDefinition<'_, &str, &str> = TableDefinition::new("identity");
/// `"{collection}\0{index}"` -> JSON `IndexDef`.
pub(crate) const INDEXES: TableDefinition<'_, &str, &str> = TableDefinition::new("indexes");
/// `"{collection}\0{index}\0{value key}"` -> document key.
pub(crate) const INDEX_ENTRIES: TableDefinition<'_, &str, &str> =
    TableDefinition::new("index_entries");

/// Version 3 adds the two index tables; the upgrade is additive.
const SCHEMA_VERSION: u32 = 3;
const DATA_GENERATION_KEY: &str = "data_generation";
/// `IDENTITY` key prefix of a collection's last committed revision:
/// `"collection_revision\0{collection}"`.
const COLLECTION_REVISION_PREFIX: &str = "collection_revision";
/// `IDENTITY` key: the `data_revision` of the last commit that also wrote
/// collection revisions. A commit by a binary that does not maintain them
/// moves `data_revision` past it, and the next open resets every collection
/// revision.
const COLLECTION_REVISIONS_THROUGH: &str = "collection_revisions_through";

/// Composite-key separator. Collection names and document keys must not
/// contain it; `apply` rejects offenders.
pub(crate) const SEP: char = '\u{0}';

/// A single mutation to persist. One `apply` call = one transaction.
pub(crate) enum StoreOp<'a> {
    PutCollection {
        name: &'a str,
        collection_type: CollectionType,
    },
    DropCollection {
        name: &'a str,
    },
    PutDocument {
        collection: &'a str,
        key: &'a str,
        doc: &'a Value,
    },
    DeleteDocument {
        collection: &'a str,
        key: &'a str,
    },
    PutIndex {
        collection: &'a str,
        name: &'a str,
        def: &'a cognigraph_core::IndexDef,
    },
    /// Removes the definition and every entry under it.
    DropIndex {
        collection: &'a str,
        name: &'a str,
    },
    PutIndexEntry {
        collection: &'a str,
        index: &'a str,
        value_key: &'a str,
        doc_key: &'a str,
    },
    DeleteIndexEntry {
        collection: &'a str,
        index: &'a str,
        value_key: &'a str,
    },
}

impl StoreOp<'_> {
    /// The collection this operation changes.
    pub(crate) fn collection(&self) -> &str {
        match self {
            StoreOp::PutCollection { name, .. } | StoreOp::DropCollection { name } => name,
            StoreOp::PutDocument { collection, .. }
            | StoreOp::DeleteDocument { collection, .. }
            | StoreOp::PutIndex { collection, .. }
            | StoreOp::DropIndex { collection, .. }
            | StoreOp::PutIndexEntry { collection, .. }
            | StoreOp::DeleteIndexEntry { collection, .. } => collection,
        }
    }
}

/// What one committed `apply` produced: the identity values readers compare
/// derived structures against, published together with the memory change.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Committed {
    pub(crate) generation: u32,
    pub(crate) revision: Uuid,
    /// Collection catalog rows written (a `PutCollection` whose row already
    /// holds the same type writes nothing).
    pub(crate) catalog_rows: usize,
}

pub(crate) struct RedbStore {
    pub(crate) db: Database,
    database_id: String,
    /// Tests: document rows read through `get_document_raw`.
    #[cfg(test)]
    pub(crate) row_reads: std::sync::atomic::AtomicU64,
    /// Tests: a (collection, key) row whose every read fails, as an I/O
    /// error or an unreadable row would.
    #[cfg(test)]
    pub(crate) failing_row: std::sync::Mutex<Option<(String, String)>>,
    /// Tests: commits made durable as they committed, plus the commits that
    /// made deferred ones durable.
    #[cfg(test)]
    pub(crate) durable_commits: std::sync::atomic::AtomicU64,
    /// Tests: whole-collection reads through `for_each_document`.
    #[cfg(test)]
    pub(crate) document_scans: std::sync::atomic::AtomicU64,
}

fn collection_revision_key(collection: &str) -> String {
    format!("{COLLECTION_REVISION_PREFIX}{SEP}{collection}")
}

/// The collection's revision as `txn` sees it, or the store-wide revision
/// for a collection the store does not hold.
fn revision_in(txn: &redb::ReadTransaction, collection: &str) -> Result<Uuid> {
    let identity = txn.open_table(IDENTITY).map_err(store_err)?;
    let value = match identity
        .get(collection_revision_key(collection).as_str())
        .map_err(store_err)?
    {
        Some(value) => value.value().to_string(),
        None => identity
            .get("data_revision")
            .map_err(store_err)?
            .ok_or_else(|| store_err("missing data_revision"))?
            .value()
            .to_string(),
    };
    Uuid::parse_str(&value).map_err(store_err)
}

pub(crate) fn store_err(e: impl std::fmt::Display) -> CogniGraphError {
    CogniGraphError::BackendError(format!("native storage: {e}"))
}

/// Deepest accepted nesting of arrays and objects in a stored document, the
/// document object itself counting as level 1.
///
/// Stored rows are read back with a JSON parser that stops at 128 nested
/// containers. A deeper document could be written but never read again, and
/// in resident mode it stopped the store from opening. The limit leaves room
/// for the envelopes that wrap a document in a snapshot or an API response.
pub const MAX_DOCUMENT_DEPTH: usize = 100;

/// Refuse a document that the store could not read back.
pub(crate) fn check_document_depth(collection: &str, key: &str, doc: &Value) -> Result<()> {
    // Iterative on purpose: the value comes from a caller and may be deeper
    // than the stack allows a recursive walk to go.
    let mut pending = vec![(doc, 1usize)];
    while let Some((value, depth)) = pending.pop() {
        let children: Box<dyn Iterator<Item = &Value>> = match value {
            Value::Array(items) => Box::new(items.iter()),
            Value::Object(fields) => Box::new(fields.values()),
            _ => continue,
        };
        if depth > MAX_DOCUMENT_DEPTH {
            return Err(CogniGraphError::ValidationError(format!(
                "document `{collection}/{key}` nests arrays and objects deeper than the limit of {MAX_DOCUMENT_DEPTH}"
            )));
        }
        pending.extend(children.map(|child| (child, depth + 1)));
    }
    Ok(())
}

/// Parse one stored row, naming the row when it cannot be read.
pub(crate) fn parse_stored(composite: &str, json: &str) -> Result<Value> {
    serde_json::from_str(json).map_err(|error| {
        let (collection, key) = composite.split_once(SEP).unwrap_or((composite, ""));
        store_err(format!(
            "stored document `{collection}/{key}` cannot be read: {error}"
        ))
    })
}

pub(crate) fn check_name(name: &str) -> Result<()> {
    if name.contains(SEP) {
        return Err(CogniGraphError::ValidationError(
            "collection names and document keys must not contain NUL".into(),
        ));
    }
    Ok(())
}

pub(crate) fn composite_key(collection: &str, key: &str) -> String {
    format!("{collection}{SEP}{key}")
}

/// Every key of `table` that starts with `prefix`. Prefixes end in the
/// NUL separator, so the exclusive upper bound is the prefix with that
/// final NUL replaced by the next byte: everything under the prefix sorts
/// below it and nothing else sorts between.
fn keys_with_prefix<T: ReadableTable<&'static str, &'static str>>(
    table: &T,
    prefix: &str,
) -> Result<Vec<String>> {
    let base = prefix.strip_suffix(SEP).unwrap_or(prefix);
    let end = format!("{base}\u{1}");
    table
        .range(prefix..end.as_str())
        .map_err(store_err)?
        .map(|entry| entry.map(|(key, _)| key.value().to_string()))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(store_err)
}

fn collection_type_to_u8(collection_type: CollectionType) -> u8 {
    match collection_type {
        CollectionType::Document => 0,
        CollectionType::Edge => 1,
    }
}

pub(crate) fn collection_type_from_u8(raw: u8) -> Result<CollectionType> {
    match raw {
        0 => Ok(CollectionType::Document),
        1 => Ok(CollectionType::Edge),
        other => Err(store_err(format!("unknown collection type tag {other}"))),
    }
}

impl RedbStore {
    /// Create or open the database at `path` and validate the schema version.
    #[cfg(test)]
    pub(crate) fn open(path: &Path) -> Result<Self> {
        Self::open_with_page_cache(path, None)
    }

    /// As [`Self::open`], with the redb page cache set to `page_cache_bytes`
    /// when given (the redb default otherwise).
    pub(crate) fn open_with_page_cache(
        path: &Path,
        page_cache_bytes: Option<usize>,
    ) -> Result<Self> {
        let db = match page_cache_bytes {
            Some(bytes) => redb::Builder::new()
                .set_cache_size(bytes)
                .create(path)
                .map_err(store_err)?,
            None => Database::create(path).map_err(store_err)?,
        };

        let txn = db.begin_write().map_err(store_err)?;
        let database_id;
        {
            let mut meta = txn.open_table(META).map_err(store_err)?;
            let version = meta
                .get("schema_version")
                .map_err(store_err)?
                .map(|guard| guard.value());
            match version {
                Some(v) if v > SCHEMA_VERSION => {
                    return Err(store_err(format!(
                        "database schema version {v} is newer than supported {SCHEMA_VERSION}"
                    )));
                }
                _ => {}
            }
            let mut identity = txn.open_table(IDENTITY).map_err(store_err)?;
            if version != Some(SCHEMA_VERSION) {
                // Atomic metadata-only upgrade. Older binaries must reject
                // this version: they cannot maintain the revision UUID.
                for key in ["database_id", "data_revision"] {
                    identity
                        .insert(key, Uuid::new_v4().to_string().as_str())
                        .map_err(store_err)?;
                }
                meta.insert("schema_version", SCHEMA_VERSION)
                    .map_err(store_err)?;
            }
            let read_id = |key: &str| -> Result<Uuid> {
                let value = identity
                    .get(key)
                    .map_err(store_err)?
                    .ok_or_else(|| store_err(format!("missing {key}")))?;
                Uuid::parse_str(value.value()).map_err(store_err)
            };
            database_id = read_id("database_id")?.to_string();
            let revision = read_id("data_revision")?.to_string();
            let through = identity
                .get(COLLECTION_REVISIONS_THROUGH)
                .map_err(store_err)?
                .map(|value| value.value().to_string());
            if through.as_deref() != Some(revision.as_str()) {
                // First open by a binary that keeps collection revisions, or
                // a commit by one that does not: every collection starts from
                // the store-wide revision, which changed with that commit.
                let names: Vec<String> = txn
                    .open_table(COLLECTIONS)
                    .map_err(store_err)?
                    .iter()
                    .map_err(store_err)?
                    .map(|entry| entry.map(|(name, _)| name.value().to_string()))
                    .collect::<std::result::Result<_, _>>()
                    .map_err(store_err)?;
                for name in names {
                    identity
                        .insert(collection_revision_key(&name).as_str(), revision.as_str())
                        .map_err(store_err)?;
                }
                identity
                    .insert(COLLECTION_REVISIONS_THROUGH, revision.as_str())
                    .map_err(store_err)?;
            }
            // Ensure the data tables exist so load() never has to handle
            // missing tables.
            txn.open_table(COLLECTIONS).map_err(store_err)?;
            txn.open_table(DOCUMENTS).map_err(store_err)?;
            txn.open_table(INDEXES).map_err(store_err)?;
            txn.open_table(INDEX_ENTRIES).map_err(store_err)?;
        }
        txn.commit().map_err(store_err)?;

        Ok(Self {
            db,
            database_id,
            #[cfg(test)]
            row_reads: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            failing_row: std::sync::Mutex::new(None),
            #[cfg(test)]
            durable_commits: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            document_scans: std::sync::atomic::AtomicU64::new(0),
        })
    }

    pub(crate) fn database_id(&self) -> &str {
        &self.database_id
    }

    /// A unique token for this exact commit, including divergent restores
    /// whose database UUID and numeric generation are otherwise identical.
    pub(crate) fn data_revision(&self) -> Result<Uuid> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let identity = txn.open_table(IDENTITY).map_err(store_err)?;
        let value = identity
            .get("data_revision")
            .map_err(store_err)?
            .ok_or_else(|| store_err("missing data_revision"))?;
        Uuid::parse_str(value.value()).map_err(store_err)
    }

    /// The revision of the last commit that changed `collection`: what the
    /// collection's saved text indexes are stamped with, so writes to other
    /// collections leave them current. Falls back to the store-wide revision
    /// for a collection the store does not hold.
    pub(crate) fn collection_revision(&self, collection: &str) -> Result<Uuid> {
        let txn = self.db.begin_read().map_err(store_err)?;
        revision_in(&txn, collection)
    }

    /// Cheap readiness probe for the durable native store.
    ///
    /// Opening the backend validates the schema once, but readiness is a
    /// live question: a later redb/read failure must make `/health/database`
    /// fail instead of inheriting the in-memory backend's unconditional
    /// success. Touch the metadata record and both data tables in one read
    /// transaction without scanning user data.
    pub(crate) fn ping(&self) -> Result<()> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let meta = txn.open_table(META).map_err(store_err)?;
        if meta.get("schema_version").map_err(store_err)?.is_none() {
            return Err(store_err("missing schema version"));
        }
        txn.open_table(COLLECTIONS).map_err(store_err)?;
        txn.open_table(DOCUMENTS).map_err(store_err)?;
        Ok(())
    }

    /// Load the entire database into the in-memory representation.
    #[allow(clippy::type_complexity)]
    #[cfg(test)]
    pub(crate) fn load(
        &self,
    ) -> Result<(
        HashMap<String, std::collections::BTreeMap<String, Value>>,
        HashMap<String, CollectionType>,
    )> {
        let mut collections: HashMap<String, std::collections::BTreeMap<String, Value>> =
            HashMap::new();
        let collection_types = self.load_each(|collection, key, doc| {
            collections
                .entry(collection.to_string())
                .or_default()
                .insert(key.to_string(), doc);
        })?;
        for name in collection_types.keys() {
            collections.entry(name.clone()).or_default();
        }
        Ok((collections, collection_types))
    }

    /// Every stored document, handed to `put` one at a time as it is
    /// parsed, so the caller never holds more than it keeps; returns the
    /// collection types.
    pub(crate) fn load_each(
        &self,
        mut put: impl FnMut(&str, &str, Value),
    ) -> Result<HashMap<String, CollectionType>> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let mut collection_types = HashMap::new();

        let types_table = txn.open_table(COLLECTIONS).map_err(store_err)?;
        for entry in types_table.iter().map_err(store_err)? {
            let (key, value) = entry.map_err(store_err)?;
            let name = key.value().to_string();
            collection_types.insert(name, collection_type_from_u8(value.value())?);
        }

        let docs_table = txn.open_table(DOCUMENTS).map_err(store_err)?;
        for entry in docs_table.iter().map_err(store_err)? {
            let (key, value) = entry.map_err(store_err)?;
            let composite = key.value();
            let Some((collection, doc_key)) = composite.split_once(SEP) else {
                return Err(store_err(format!("malformed document key `{composite}`")));
            };
            put(collection, doc_key, parse_stored(composite, value.value())?);
        }

        Ok(collection_types)
    }

    /// Load only collection types and key sets (no JSON parsing) — the
    /// resident set for paged mode.
    #[allow(clippy::type_complexity)]
    pub(crate) fn load_keys(
        &self,
    ) -> Result<(
        HashMap<String, std::collections::BTreeSet<String>>,
        HashMap<String, CollectionType>,
    )> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let mut keys: HashMap<String, std::collections::BTreeSet<String>> = HashMap::new();
        let mut collection_types = HashMap::new();
        let types_table = txn.open_table(COLLECTIONS).map_err(store_err)?;
        for entry in types_table.iter().map_err(store_err)? {
            let (key, value) = entry.map_err(store_err)?;
            let name = key.value().to_string();
            collection_types.insert(name.clone(), collection_type_from_u8(value.value())?);
            keys.entry(name).or_default();
        }
        let docs_table = txn.open_table(DOCUMENTS).map_err(store_err)?;
        for entry in docs_table.iter().map_err(store_err)? {
            let (key, _) = entry.map_err(store_err)?;
            if let Some((collection, doc_key)) = key.value().split_once(SEP) {
                keys.entry(collection.to_string())
                    .or_default()
                    .insert(doc_key.to_string());
            }
        }
        Ok((keys, collection_types))
    }

    /// Range-scan one collection with limit/offset applied mid-scan.
    pub(crate) fn scan_collection_page(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let table = txn.open_table(DOCUMENTS).map_err(store_err)?;
        let start = format!("{collection}{SEP}");
        let end = format!("{collection}\u{1}");
        table
            .range(start.as_str()..end.as_str())
            .map_err(store_err)?
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .map(|entry| {
                let (key, value) = entry.map_err(store_err)?;
                parse_stored(key.value(), value.value())
            })
            .collect()
    }

    /// Range-scan one collection strictly after a document key. The redb
    /// table is ordered by `collection NUL key`, so this maps directly to a
    /// primary-key cursor without walking the skipped prefix.
    pub(crate) fn scan_collection_after_key(
        &self,
        collection: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Value>> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let table = txn.open_table(DOCUMENTS).map_err(store_err)?;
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
                parse_stored(key.value(), value.value())
            })
            .collect()
    }

    /// Filter one collection while walking the redb range, retaining only the
    /// requested post-filter page. Like [`Self::for_each_document`], this
    /// never materializes every document in the collection before applying a
    /// selective predicate or limit.
    pub(crate) fn scan_collection_filtered(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        limit: Option<usize>,
        offset: Option<usize>,
        // The document as a read returns it; predicates see that document.
        read_as: impl Fn(Value) -> Value,
    ) -> Result<Vec<Value>> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let table = txn.open_table(DOCUMENTS).map_err(store_err)?;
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
            let document = read_as(parse_stored(key.value(), value.value())?);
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

    /// Monotonic counter bumped by every committed write batch. Used to
    /// validate derived structures (the vector sidecar) across restarts.
    pub(crate) fn data_generation(&self) -> Result<u32> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let meta = txn.open_table(META).map_err(store_err)?;
        Ok(meta
            .get(DATA_GENERATION_KEY)
            .map_err(store_err)?
            .map(|g| g.value())
            .unwrap_or(0))
    }

    /// Read one document's full JSON (the source of truth, including
    /// fields stripped from memory in sidecar mode).
    pub(crate) fn get_document_raw(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        #[cfg(test)]
        self.row_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        #[cfg(test)]
        self.injected_read_failure(collection, key)?;
        let txn = self.db.begin_read().map_err(store_err)?;
        let table = txn.open_table(DOCUMENTS).map_err(store_err)?;
        match table
            .get(composite_key(collection, key).as_str())
            .map_err(store_err)?
        {
            Some(guard) => Ok(Some(
                serde_json::from_str(guard.value()).map_err(store_err)?,
            )),
            None => Ok(None),
        }
    }

    /// Visit every document of `collection` in key order, one row at a
    /// time, from one snapshot, and return the collection's revision in that
    /// snapshot. Only the row being visited is held, so a derivative built
    /// this way never holds the whole collection.
    pub(crate) fn for_each_document(
        &self,
        collection: &str,
        mut visit: impl FnMut(String, Value) -> Result<()>,
    ) -> Result<Uuid> {
        #[cfg(test)]
        self.document_scans
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let txn = self.db.begin_read().map_err(store_err)?;
        let revision = revision_in(&txn, collection)?;
        let table = txn.open_table(DOCUMENTS).map_err(store_err)?;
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
            self.injected_read_failure(collection, &doc_key)?;
            visit(doc_key, parse_stored(key.value(), value.value())?)?;
        }
        Ok(revision)
    }

    /// Tests: fail a read of the row `failing_row` names.
    #[cfg(test)]
    fn injected_read_failure(&self, collection: &str, key: &str) -> Result<()> {
        let failing = self.failing_row.lock().unwrap();
        if failing
            .as_ref()
            .is_some_and(|(c, k)| c == collection && k == key)
        {
            return Err(cognigraph_core::CogniGraphError::BackendError(format!(
                "injected read failure for {collection}/{key}"
            )));
        }
        Ok(())
    }

    /// Tests: one collection's documents (key order) from the truth store.
    #[cfg(test)]
    pub(crate) fn scan_collection(&self, collection: &str) -> Result<Vec<(String, Value)>> {
        let mut docs = Vec::new();
        self.for_each_document(collection, |key, doc| {
            docs.push((key, doc));
            Ok(())
        })?;
        Ok(docs)
    }

    /// Apply a batch of mutations in one committed transaction, made durable
    /// before it returns. Offline repair uses it; the server applies through
    /// [`Self::apply_shared`].
    pub(crate) fn apply(&self, ops: &[StoreOp<'_>]) -> Result<Committed> {
        self.apply_in(ops, None)
    }

    /// Every unique-index entry of `collection` that names the document
    /// `key`, as `(index, value key)` pairs.
    pub(crate) fn index_entries_naming(
        &self,
        collection: &str,
        key: &str,
    ) -> Result<Vec<(String, String)>> {
        let txn = self.db.begin_read().map_err(store_err)?;
        let entries = match txn.open_table(INDEX_ENTRIES) {
            Ok(table) => table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(error) => return Err(store_err(error)),
        };
        let prefix = format!("{collection}{SEP}");
        let end = format!("{collection}\u{1}");
        let mut naming = Vec::new();
        for entry in entries
            .range(prefix.as_str()..end.as_str())
            .map_err(store_err)?
        {
            let (entry_key, doc_key) = entry.map_err(store_err)?;
            if doc_key.value() != key {
                continue;
            }
            if let Some((index, value_key)) = entry_key.value()[prefix.len()..].split_once(SEP) {
                naming.push((index.to_string(), value_key.to_string()));
            }
        }
        Ok(naming)
    }

    /// Apply a batch of mutations in one committed transaction. Inside a
    /// deferred-durability scope (a CGQL statement writing many rows) the
    /// commit is applied and visible but made durable only when the scope
    /// ends, together with the statement's other commits.
    pub(crate) fn apply_shared(
        self: &std::sync::Arc<Self>,
        ops: &[StoreOp<'_>],
    ) -> Result<Committed> {
        self.apply_in(ops, Some(self))
    }

    fn apply_in(
        &self,
        ops: &[StoreOp<'_>],
        shared: Option<&std::sync::Arc<Self>>,
    ) -> Result<Committed> {
        let mut txn = self.db.begin_write().map_err(store_err)?;
        // Outside a deferred-durability scope nothing is registered and the
        // commit is durable. A store opened for several processes refuses a
        // non-durable commit and then commits durably too; the scope's later
        // empty commit is harmless.
        let deferred = shared.is_some_and(|this| {
            let store: std::sync::Arc<Self> = this.clone();
            cognigraph_core::durability::defer_commit(
                std::sync::Arc::as_ptr(this) as usize,
                move || store,
            )
        }) && txn.set_durability(redb::Durability::None).is_ok();
        let mut committed = Committed {
            generation: 0,
            revision: Uuid::nil(),
            catalog_rows: 0,
        };
        {
            let mut meta = txn.open_table(META).map_err(store_err)?;
            let generation = meta
                .get(DATA_GENERATION_KEY)
                .map_err(store_err)?
                .map(|g| g.value())
                .unwrap_or(0);
            committed.generation = generation.wrapping_add(1);
            meta.insert(DATA_GENERATION_KEY, committed.generation)
                .map_err(store_err)?;
            committed.revision = Uuid::new_v4();
            let revision = committed.revision.to_string();
            let mut identity = txn.open_table(IDENTITY).map_err(store_err)?;
            identity
                .insert("data_revision", revision.as_str())
                .map_err(store_err)?;
            for op in ops {
                let key = collection_revision_key(op.collection());
                if matches!(op, StoreOp::DropCollection { .. }) {
                    identity.remove(key.as_str()).map_err(store_err)?;
                } else {
                    identity
                        .insert(key.as_str(), revision.as_str())
                        .map_err(store_err)?;
                }
            }
            identity
                .insert(COLLECTION_REVISIONS_THROUGH, revision.as_str())
                .map_err(store_err)?;
        }
        {
            let mut collections = txn.open_table(COLLECTIONS).map_err(store_err)?;
            let mut documents = txn.open_table(DOCUMENTS).map_err(store_err)?;
            let mut indexes = txn.open_table(INDEXES).map_err(store_err)?;
            let mut entries = txn.open_table(INDEX_ENTRIES).map_err(store_err)?;

            for op in ops {
                match op {
                    StoreOp::PutCollection {
                        name,
                        collection_type,
                    } => {
                        check_name(name)?;
                        let row = collection_type_to_u8(*collection_type);
                        let current = collections
                            .get(*name)
                            .map_err(store_err)?
                            .map(|stored| stored.value());
                        if current != Some(row) {
                            collections.insert(*name, row).map_err(store_err)?;
                            committed.catalog_rows += 1;
                        }
                    }
                    StoreOp::DropCollection { name } => {
                        collections.remove(*name).map_err(store_err)?;
                        let prefix = format!("{name}{SEP}");
                        for key in keys_with_prefix(&documents, &prefix)? {
                            documents.remove(key.as_str()).map_err(store_err)?;
                        }
                        for key in keys_with_prefix(&indexes, &prefix)? {
                            indexes.remove(key.as_str()).map_err(store_err)?;
                        }
                        for key in keys_with_prefix(&entries, &prefix)? {
                            entries.remove(key.as_str()).map_err(store_err)?;
                        }
                    }
                    StoreOp::PutDocument {
                        collection,
                        key,
                        doc,
                    } => {
                        check_name(collection)?;
                        check_name(key)?;
                        let json = serde_json::to_string(doc).map_err(store_err)?;
                        documents
                            .insert(composite_key(collection, key).as_str(), json.as_str())
                            .map_err(store_err)?;
                    }
                    StoreOp::DeleteDocument { collection, key } => {
                        documents
                            .remove(composite_key(collection, key).as_str())
                            .map_err(store_err)?;
                    }
                    StoreOp::PutIndex {
                        collection,
                        name,
                        def,
                    } => {
                        check_name(collection)?;
                        check_name(name)?;
                        let json = serde_json::to_string(def).map_err(store_err)?;
                        indexes
                            .insert(composite_key(collection, name).as_str(), json.as_str())
                            .map_err(store_err)?;
                    }
                    StoreOp::DropIndex { collection, name } => {
                        indexes
                            .remove(composite_key(collection, name).as_str())
                            .map_err(store_err)?;
                        let prefix = format!("{collection}{SEP}{name}{SEP}");
                        for key in keys_with_prefix(&entries, &prefix)? {
                            entries.remove(key.as_str()).map_err(store_err)?;
                        }
                    }
                    StoreOp::PutIndexEntry {
                        collection,
                        index,
                        value_key,
                        doc_key,
                    } => {
                        entries
                            .insert(
                                format!("{collection}{SEP}{index}{SEP}{value_key}").as_str(),
                                *doc_key,
                            )
                            .map_err(store_err)?;
                    }
                    StoreOp::DeleteIndexEntry {
                        collection,
                        index,
                        value_key,
                    } => {
                        entries
                            .remove(format!("{collection}{SEP}{index}{SEP}{value_key}").as_str())
                            .map_err(store_err)?;
                    }
                }
            }
        }
        txn.commit().map_err(store_err)?;
        #[cfg(test)]
        if !deferred {
            self.durable_commits
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        #[cfg(not(test))]
        let _ = deferred;
        Ok(committed)
    }
}

impl cognigraph_core::durability::DurableSync for RedbStore {
    /// An empty durable commit, which makes every earlier non-durable commit
    /// of this database durable with it.
    fn make_durable(&self) -> Result<()> {
        self.db
            .begin_write()
            .map_err(store_err)?
            .commit()
            .map_err(store_err)?;
        #[cfg(test)]
        self.durable_commits
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(test)]
#[path = "storage_identity_tests.rs"]
mod identity_tests;

#[cfg(test)]
#[path = "storage_depth_tests.rs"]
mod depth_tests;

#[cfg(test)]
#[path = "storage_revision_tests.rs"]
mod revision_tests;
