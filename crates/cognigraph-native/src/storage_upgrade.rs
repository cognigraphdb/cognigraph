//! Moves a store of an earlier format to the current one, which keeps vectors
//! apart from their documents. The store is copied into a new file beside it,
//! and the finished copy takes the place of the old file in one step: a move
//! that stops at any moment leaves the old store as it was. What a stopped
//! move left behind is removed when the store is opened again.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use cognigraph_core::{CogniGraphError, EMBEDDING, Result, VECTOR_MARKER};
use redb::{
    Database, Durability, ReadTransaction, ReadableDatabase, ReadableTable, ReadableTableMetadata,
    TableDefinition, TableError, WriteTransaction,
};

use crate::repair::OfflineStore;
use crate::storage::{
    COLLECTIONS, DOCUMENTS, IDENTITY, INDEX_ENTRIES, INDEXES, META, SCHEMA_VERSION, new_identity,
    parse_stored, store_err,
};
use crate::storage_rows::{DocumentTables, parts_of};

#[path = "storage_upgrade_files.rs"]
mod files;
use files::{create_like, remove_leftover, sync_directory, upgrade_path};

/// The page cache for a file that is read or written once and in order.
const SMALL_CACHE_BYTES: usize = 64 << 20;
/// How much one commit copies, so that a move holds no more than that.
const COMMIT_BYTES: usize = if cfg!(test) { 128 } else { 32 << 20 };
/// One in so many commits is written to the disk. Until then redb remembers
/// every page of those before it.
const DURABLE_EVERY: usize = if cfg!(test) { 4 } else { 32 };
/// The first format that names a store and the revisions of its collections.
const FIRST_WITH_IDENTITY: u32 = 3;
const TELL_EVERY: Duration = Duration::from_secs(10);

/// The version of the format that stores have.
pub const STORE_FORMAT: u32 = SCHEMA_VERSION;

/// The version of the format of the store at `path`, when it is an earlier one
/// than the current. The file is only read, unless its server was killed: then
/// it is recovered first, as the next server would.
pub fn earlier_format(path: &Path) -> Result<Option<u32>> {
    Ok(format_of(path)?.filter(|version| *version < SCHEMA_VERSION))
}

/// Moves the store at `path` to the current format. Returns the version of the
/// format it had, or `None` when that is the current one.
pub fn upgrade_store(path: &Path) -> Result<Option<u32>> {
    let version = format_of(path)?;
    let version = version.ok_or_else(|| store_err("the file is not a CogniGraph store"))?;
    if version == SCHEMA_VERSION {
        return Ok(None);
    }
    open_current(path, Some(SMALL_CACHE_BYTES))?;
    Ok(Some(version))
}

fn format_of(path: &Path) -> Result<Option<u32>> {
    let version = version(&OfflineStore::open(path)?.begin_read()?)?;
    match version {
        Some(newer) if newer > SCHEMA_VERSION => Err(newer_than_supported(newer)),
        version => Ok(version),
    }
}

pub(crate) fn newer_than_supported(version: u32) -> CogniGraphError {
    store_err(format!(
        "database schema version {version} is newer than supported {SCHEMA_VERSION}"
    ))
}

/// Opens the store at `path`, which is created if there is none. One of an
/// earlier format is moved to the current one first.
pub(crate) fn open_current(path: &Path, page_cache_bytes: Option<usize>) -> Result<Database> {
    let store = open(path, page_cache_bytes)?;
    if earlier(&store)?.is_none() {
        remove_leftover(path);
        return Ok(store);
    }
    // The new file gets the page cache, and the old one is read with a small
    // one. Another process may move the store before it is open again.
    drop(store);
    let store = open(path, Some(SMALL_CACHE_BYTES))?;
    match earlier(&store)? {
        Some(version) => move_store(&store, version, path, page_cache_bytes),
        None => {
            drop(store);
            open(path, page_cache_bytes)
        }
    }
}

fn open(path: &Path, page_cache_bytes: Option<usize>) -> Result<Database> {
    let mut builder = redb::Builder::new();
    if let Some(bytes) = page_cache_bytes {
        builder.set_cache_size(bytes);
    }
    builder.create(path).map_err(store_err)
}

/// The version of the format; a new file has none yet.
fn version(txn: &ReadTransaction) -> Result<Option<u32>> {
    let meta = match txn.open_table(META) {
        Err(TableError::TableDoesNotExist(_)) => return Ok(None),
        meta => meta.map_err(store_err)?,
    };
    let version = meta.get("schema_version").map_err(store_err)?;
    Ok(version.map(|version| version.value()))
}

fn earlier(store: &Database) -> Result<Option<u32>> {
    let version = version(&store.begin_read().map_err(store_err)?)?;
    Ok(version.filter(|version| *version < SCHEMA_VERSION))
}

/// Moves `old`, the open store at `path`, which stays locked until the new
/// file has its place.
fn move_store(
    old: &Database,
    version: u32,
    path: &Path,
    page_cache_bytes: Option<usize>,
) -> Result<Database> {
    let started = Instant::now();
    // The file behind a link is replaced, and the link stays.
    let path = fs::canonicalize(path).map_err(store_err)?;
    let beside = upgrade_path(&path);
    let shown = path.display();
    tracing::info!("moving the store {shown} from format {version} to {SCHEMA_VERSION}");
    // The move ends with this, so it does not begin where it cannot be done.
    let moved = sync_directory(&path).and_then(|()| {
        let store = copy_store(old, version, &path, &beside, page_cache_bytes)?;
        step(&path)?;
        fs::rename(&beside, &path).map_err(store_err)?;
        Ok(store)
    });
    let store = moved.map_err(|error| {
        let _ = fs::remove_file(&beside);
        store_err(format!(
            "the store {shown} could not be moved to format {SCHEMA_VERSION} and is as it was \
             (a move writes the whole new store beside the old one first): {error}"
        ))
    })?;
    step(&path)
        .and_then(|()| sync_directory(&path))
        .map_err(|error| {
            store_err(format!(
                "the store {shown} has format {SCHEMA_VERSION} now, but its directory could not be \
                 written to the disk, and a power failure could still bring the old file back: \
                 {error}"
            ))
        })?;
    let seconds = started.elapsed().as_secs_f64();
    tracing::info!("the store {shown} has format {SCHEMA_VERSION}, after {seconds:.1} s");
    Ok(store)
}

/// Copies `old` into a new store at `beside` that is complete and written to
/// the disk when this returns.
fn copy_store(
    old: &Database,
    version: u32,
    path: &Path,
    beside: &Path,
    page_cache_bytes: Option<usize>,
) -> Result<Database> {
    step(path)?;
    create_like(&fs::metadata(path).map_err(store_err)?, beside).map_err(store_err)?;
    step(path)?;
    let store = open(beside, page_cache_bytes)?;
    let from = old.begin_read().map_err(store_err)?;
    copy_documents(&from, &store, path)?;
    for table in [INDEXES, INDEX_ENTRIES] {
        copy_texts(&from, &store, table, path)?;
    }
    step(path)?;
    let txn = store.begin_write().map_err(store_err)?;
    {
        let mut collections = txn.open_table(COLLECTIONS).map_err(store_err)?;
        for row in from
            .open_table(COLLECTIONS)
            .map_err(store_err)?
            .iter()
            .map_err(store_err)?
        {
            let (name, kind) = row.map_err(store_err)?;
            collections
                .insert(name.value(), kind.value())
                .map_err(store_err)?;
        }
        let mut identity = txn.open_table(IDENTITY).map_err(store_err)?;
        if version < FIRST_WITH_IDENTITY {
            new_identity(&mut identity)?;
        } else {
            // It is the same data: files that were made from it stay current.
            for row in from
                .open_table(IDENTITY)
                .map_err(store_err)?
                .iter()
                .map_err(store_err)?
            {
                let (key, value) = row.map_err(store_err)?;
                identity
                    .insert(key.value(), value.value())
                    .map_err(store_err)?;
            }
        }
        let mut meta = txn.open_table(META).map_err(store_err)?;
        for row in from
            .open_table(META)
            .map_err(store_err)?
            .iter()
            .map_err(store_err)?
        {
            let (key, value) = row.map_err(store_err)?;
            meta.insert(key.value(), value.value()).map_err(store_err)?;
        }
        meta.insert("schema_version", SCHEMA_VERSION)
            .map_err(store_err)?;
    }
    // This makes the commits before it durable too.
    txn.commit().map_err(store_err)?;
    Ok(store)
}

fn copy_documents(from: &ReadTransaction, to: &Database, path: &Path) -> Result<()> {
    let documents = from.open_table(DOCUMENTS).map_err(store_err)?;
    let every = documents.len().map_err(store_err)?;
    let mut rows = documents.iter().map_err(store_err)?;
    let (mut copied, mut told) = (0u64, Instant::now());
    in_commits(to, path, |txn| {
        let mut tables = DocumentTables::open(txn)?;
        let mut bytes = 0;
        for row in rows.by_ref() {
            let (composite, text) = row.map_err(store_err)?;
            bytes += copy_document(&mut tables, composite.value(), text.value())?;
            copied += 1;
            if told.elapsed() >= TELL_EVERY {
                told = Instant::now();
                tracing::info!("moved {copied} of {every} documents");
            }
            if bytes >= COMMIT_BYTES {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

/// Copies one document, which an earlier format has whole in one row, and
/// returns the length of what it read.
fn copy_document(tables: &mut DocumentTables<'_>, composite: &str, text: &str) -> Result<usize> {
    let named = |field: &str| text.contains(&format!("\"{field}\""));
    if !named(EMBEDDING) && !named(VECTOR_MARKER) {
        tables.put_text(composite, text)?;
        return Ok(text.len());
    }
    match parse_stored(composite, text).map(parts_of) {
        Ok((doc, vector)) => {
            tables.put_text(composite, &doc.to_string())?;
            if let Some(vector) = vector {
                tables.put_vector(composite, &vector)?;
            }
        }
        Err(error) => {
            tracing::warn!("{error}; it is copied as it is, for a repair");
            tables.put_text(composite, text)?;
        }
    }
    Ok(text.len())
}

fn copy_texts(
    from: &ReadTransaction,
    to: &Database,
    table: TableDefinition<'_, &'static str, &'static str>,
    path: &Path,
) -> Result<()> {
    // The first formats have no indexes.
    let texts = match from.open_table(table) {
        Err(TableError::TableDoesNotExist(_)) => return Ok(()),
        texts => texts.map_err(store_err)?,
    };
    let mut rows = texts.iter().map_err(store_err)?;
    in_commits(to, path, |txn| {
        let mut table = txn.open_table(table).map_err(store_err)?;
        let mut bytes = 0;
        for row in rows.by_ref() {
            let (key, text) = row.map_err(store_err)?;
            table.insert(key.value(), text.value()).map_err(store_err)?;
            bytes += key.value().len() + text.value().len();
            if bytes >= COMMIT_BYTES {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

/// Commits what `batch` writes until it says that nothing is left. The last
/// commit of the move makes all of it durable.
fn in_commits(
    to: &Database,
    path: &Path,
    mut batch: impl FnMut(&WriteTransaction) -> Result<bool>,
) -> Result<()> {
    for commit in 1.. {
        step(path)?;
        let mut txn = to.begin_write().map_err(store_err)?;
        if commit % DURABLE_EVERY != 0 {
            txn.set_durability(Durability::None).map_err(store_err)?;
        }
        let more = batch(&txn)?;
        txn.commit().map_err(store_err)?;
        if !more {
            break;
        }
    }
    Ok(())
}

/// Tests stop a move here, or look at its files.
#[cfg(not(test))]
fn step(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
use tests::step;

#[cfg(test)]
#[path = "storage_upgrade_tests.rs"]
mod tests;
