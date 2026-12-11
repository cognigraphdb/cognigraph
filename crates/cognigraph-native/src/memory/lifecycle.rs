//! The lifecycle of rebuildable derivatives: vector sidecar files, text
//! index directories, and the in-memory indexes built from a collection.
//!
//! A derivative exists only for a collection that exists. A drop removes the
//! collection's derivatives from memory and from disk while it holds the
//! state write lock; opening a store removes the files of collections it no
//! longer has (left by an earlier version, a crash, or a build that raced a
//! drop) and keeps at most [`NativeBackend::TEXT_INDEX_LIMIT`] text index
//! directories. Text index directories are written by background saves
//! (`text_index_save`); a copy a save left half-written is removed when the
//! store opens. The text index cache holds at most that many indexes; the
//! least recently used one is evicted with its directory.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cognigraph_core::{CogniGraphError, Result};

use super::NativeBackend;
use crate::text_index::TextIndex;

/// Orders text index uses across the process, for eviction.
static TEXT_INDEX_CLOCK: AtomicU64 = AtomicU64::new(0);

const VECTORS: &str = "vectors";
const TANTIVY: &str = "tantivy";
/// A text index copy a background save was writing.
const TANTIVY_COPY: &str = "tantivy.tmp";

/// A cached text index and when it was last used.
pub(super) struct CachedText {
    pub(super) index: Arc<TextIndex>,
    used: AtomicU64,
}

impl CachedText {
    fn new(index: Arc<TextIndex>) -> Self {
        Self {
            index,
            used: AtomicU64::new(TEXT_INDEX_CLOCK.fetch_add(1, Ordering::Relaxed)),
        }
    }

    /// The index, marked as just used.
    pub(super) fn touch(&self) -> Arc<TextIndex> {
        self.used.store(
            TEXT_INDEX_CLOCK.fetch_add(1, Ordering::Relaxed),
            Ordering::Relaxed,
        );
        self.index.clone()
    }
}

fn poisoned(what: &str) -> CogniGraphError {
    CogniGraphError::BackendError(format!("{what} lock poisoned"))
}

impl NativeBackend {
    /// Text indexes kept per store: each distinct field list searched makes
    /// one, in memory and (with a store) on disk.
    pub const TEXT_INDEX_LIMIT: usize = 32;

    /// In-memory derivatives of `collection` (quantized vectors, sidecar
    /// mapping, text indexes, adjacency, edge triples) — diagnostics.
    pub fn derivatives_in_memory(&self, collection: &str) -> usize {
        let count = |present: bool| usize::from(present);
        let mut total = 0;
        total += self
            .quantized
            .read()
            .map_or(0, |map| count(map.contains_key(collection)));
        total += self
            .sidecars
            .read()
            .map_or(0, |map| count(map.contains_key(collection)));
        total += self
            .adjacency
            .read()
            .map_or(0, |map| count(map.contains_key(collection)));
        total += self
            .triples
            .read()
            .map_or(0, |map| count(map.contains_key(collection)));
        total += self.text_indexes.read().map_or(0, |map| {
            map.keys()
                .filter(|key| identity_collection(key).as_deref() == Some(collection))
                .count()
        });
        total
    }

    /// Cache `index` under `key`. Returns the key of the index evicted to
    /// stay within the limit, whose directory the caller retires once it
    /// holds no build gate.
    pub(super) fn insert_text_index(
        &self,
        key: &str,
        index: Arc<TextIndex>,
    ) -> Result<Option<String>> {
        let mut cache = self
            .text_indexes
            .write()
            .map_err(|_| poisoned("text index"))?;
        let mut evicted = None;
        if !cache.contains_key(key) && cache.len() >= Self::TEXT_INDEX_LIMIT {
            evicted = cache
                .iter()
                .min_by_key(|(_, cached)| cached.used.load(Ordering::Relaxed))
                .map(|(key, _)| key.clone());
            if let Some(evicted) = &evicted {
                cache.remove(evicted);
            }
        }
        cache.insert(key.to_owned(), CachedText::new(index));
        Ok(evicted)
    }

    /// Delete the directory of an evicted text index, unless a search has
    /// cached that index again. Taken under the index's build gate, so no
    /// build of it is writing the directory meanwhile.
    pub(super) fn retire_text_index(&self, evicted: Option<String>) {
        let (Some(key), Some(db_path)) = (evicted, self.store_path()) else {
            return;
        };
        self.text_index_gates.exclusive(&key, || {
            let cached = self
                .text_indexes
                .read()
                .map_or(true, |cache| cache.contains_key(&key));
            if !cached {
                remove(&crate::derivative::derivative_path(db_path, &key, TANTIVY));
            }
        });
    }

    fn store_path(&self) -> Option<&Path> {
        self.db_path.as_deref().filter(|_| self.store.is_some())
    }

    /// Forget every derivative of a dropped collection, in memory and on
    /// disk. The caller holds the state write lock, so no reader builds a
    /// vector sidecar or reads the collection meanwhile.
    pub(super) fn forget_derivatives(&self, collection: &str) {
        if let Ok(mut map) = self.quantized.write() {
            map.remove(collection);
        }
        if let Ok(mut map) = self.sidecars.write() {
            map.remove(collection);
        }
        if let Ok(mut map) = self.adjacency.write() {
            map.remove(collection);
        }
        if let Ok(mut cache) = self.text_indexes.write() {
            cache.retain(|key, _| identity_collection(key).as_deref() != Some(collection));
        }
        let (Some(db_path), Some(store)) = (self.store_path(), self.store.as_deref()) else {
            return;
        };
        remove(&crate::sidecar::sidecar_path(
            db_path,
            store.database_id(),
            collection,
        ));
        for (path, kind) in derivative_entries(db_path) {
            if kind == TANTIVY && dir_identity(&path).is_some_and(|(_, name)| name == collection) {
                remove(&path);
            }
        }
    }
}

/// Remove the derivatives beside the store at `db_path` that belong to no
/// collection of this database (`collections`), half-written ones, and the
/// text index directories beyond the limit, oldest first. Errors are
/// ignored: a derivative that cannot be removed is rebuilt or ignored, never
/// read for the wrong data.
pub(super) fn sweep_derivatives<'a>(
    db_path: &Path,
    database_id: &str,
    collections: impl IntoIterator<Item = &'a String>,
) {
    let collections: std::collections::HashSet<&str> =
        collections.into_iter().map(String::as_str).collect();
    let wanted_vectors: std::collections::HashSet<std::path::PathBuf> = collections
        .iter()
        .map(|name| crate::sidecar::sidecar_path(db_path, database_id, name))
        .collect();
    let mut text_dirs = Vec::new();
    for (path, kind) in derivative_entries(db_path) {
        match kind {
            VECTORS if !wanted_vectors.contains(&path) => remove(&path),
            TANTIVY_COPY => remove(&path),
            TANTIVY => match dir_identity(&path) {
                Some((database, name))
                    if database.as_deref() == Some(database_id)
                        && collections.contains(name.as_str()) =>
                {
                    let modified = std::fs::metadata(path.join("REVISION"))
                        .and_then(|meta| meta.modified())
                        .ok();
                    text_dirs.push((modified, path));
                }
                _ => remove(&path),
            },
            _ => {}
        }
    }
    // Newest first; the oldest beyond the limit go.
    text_dirs.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    for (_, path) in text_dirs.into_iter().skip(NativeBackend::TEXT_INDEX_LIMIT) {
        remove(&path);
    }
}

/// The collection a text index identity names.
pub(super) fn identity_collection(identity: &str) -> Option<String> {
    parse_identity(identity).map(|(_, collection)| collection)
}

fn parse_identity(identity: &str) -> Option<(Option<String>, String)> {
    serde_json::from_str::<(Option<String>, String, Vec<String>)>(identity)
        .ok()
        .map(|(database, collection, _)| (database, collection))
}

/// The (database, collection) a text index directory was built for.
fn dir_identity(dir: &Path) -> Option<(Option<String>, String)> {
    parse_identity(&std::fs::read_to_string(dir.join("IDENTITY")).ok()?)
}

/// Entries beside the store named `<store file>.<64 hex>.<kind>`, with
/// their kind: `vectors` (also a half-written `vectors.tmp`), `tantivy` or a
/// text index copy being saved, `tantivy.tmp`.
fn derivative_entries(db_path: &Path) -> Vec<(std::path::PathBuf, &'static str)> {
    let (Some(parent), Some(stem)) = (db_path.parent(), db_path.file_name()) else {
        return Vec::new();
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let prefix = format!("{}.", stem.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix(&prefix)?;
            let (digest, kind) = rest.split_at_checked(64)?;
            if !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            let kind = match kind {
                ".vectors" | ".vectors.tmp" => VECTORS,
                ".tantivy" => TANTIVY,
                ".tantivy.tmp" => TANTIVY_COPY,
                _ => return None,
            };
            Some((entry.path(), kind))
        })
        .collect()
}

pub(super) fn remove(path: &Path) {
    let result = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    if let Err(error) = result
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %error, "derivative not removed");
    }
}
