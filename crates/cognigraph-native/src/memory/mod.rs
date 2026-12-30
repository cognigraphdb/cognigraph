mod adjacency;
mod adjacency_upkeep;
mod backend;
mod batch;
mod bulk;
mod candidates;
pub use bulk::BulkInsertRefusal;
pub(crate) use indexes::{reads_marker, value_key};
pub use stored_rows::UniqueConflict;
#[cfg(test)]
mod batch_merge_tests;
#[cfg(test)]
mod collection_tests;
#[cfg(test)]
mod commit_tests;
#[cfg(test)]
mod derivative_tests;
mod derived;
mod documents;
mod draft;
#[cfg(test)]
mod edge_collections_tests;
mod edges;
#[cfg(test)]
mod edges_tests;
#[cfg(test)]
mod group_commit_tests;
mod helpers;
mod import;
mod indexed_read;
mod indexes;
#[cfg(test)]
mod key_portability_tests;
mod lifecycle;
#[cfg(test)]
mod list_lookup_tests;
#[cfg(test)]
mod lookup_key_bound_tests;
mod lookup_keys;
#[cfg(test)]
mod lookup_tests;
mod ordered;
mod ordered_read;
mod paged;
mod paged_read;
#[cfg(test)]
mod paged_tests;
mod paged_text;
#[cfg(test)]
mod paged_text_hydration_tests;
#[cfg(test)]
mod paged_text_revision_tests;
mod paged_traversal;
#[cfg(test)]
mod paged_traversal_move_tests;
#[cfg(test)]
mod paged_traversal_snapshot_tests;
mod search;
#[cfg(test)]
mod secondary_lookup_tests;
#[cfg(test)]
mod several_paths_order_tests;
#[cfg(test)]
mod several_paths_tests;
#[cfg(test)]
mod shape_tests;
mod shared_holders;
mod shortest;
mod shortest_choose;
mod shortest_ends;
mod shortest_gather;
mod shortest_left;
mod shortest_links;
#[cfg(test)]
mod shortest_tests;
#[cfg(test)]
mod sidecar_validity_tests;
#[cfg(test)]
mod snapshot_container_tests;
mod stored_rows;
mod summary;
mod text_index_save;
#[cfg(test)]
mod text_index_save_tests;
mod traversal;
#[cfg(test)]
mod traversal_unique_tests;
#[cfg(test)]
mod unread_vectors_tests;
mod vector;
mod vector_filter;
#[cfg(test)]
mod vector_marker_lookup_tests;
mod vectors;
#[cfg(test)]
mod watch_write_paths_tests;

use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;
use std::sync::atomic::AtomicU64;

use cognigraph_core::{CogniGraphError, CollectionType, Result};
use serde_json::{Map, Value, json};

use crate::row_form::Form;
use crate::sidecar::VectorSidecar;
use crate::storage::{RedbStore, StoreOp};
use crate::storage_rows::VectorWrite;

use paged::DocCache;

/// Native backend: memory-primary with optional redb durability.
///
/// All reads are served from memory. When opened with a storage path, every
/// write is committed to redb before the in-memory state mutates — see
/// `docs/architecture/native-storage.md`.
/// Where embeddings live. `Sidecar` (persistent backends only) strips
/// `embedding` from in-memory documents — redb keeps the truth, searches
/// scan a memory-mapped int8 file. See docs/architecture/native-storage.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VectorMode {
    #[default]
    Embedded,
    Sidecar,
}

/// Where documents live at read time. `Paged` keeps only key sets in RAM
/// plus a bytes-bounded LRU cache; documents page in from redb. Requires
/// `VectorMode::Sidecar`. See docs/architecture/native-storage.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StorageMode {
    #[default]
    Resident,
    Paged,
}

#[derive(Default)]
pub struct NativeBackend {
    /// Background saves of text index copies. First, so that dropping the
    /// backend waits for them before anything else is released.
    text_index_saves: text_index_save::TextIndexSaves,
    /// Serializes writers from validation through publication. A writer
    /// commits to storage holding only this, so readers are not blocked for
    /// the length of a commit. Lock order is writer, then state.
    writer: std::sync::Mutex<()>,
    /// Publication boundary: writers take it exclusively to apply an already
    /// committed change to memory and derivative state; paged point reads
    /// hold it through catalog checks and fills. Lock order is state, then
    /// document cache / derivative locks.
    state: RwLock<NativeState>,
    store: Option<std::sync::Arc<RedbStore>>,
    vector_mode: VectorMode,
    db_path: Option<std::path::PathBuf>,
    /// Bumped on every write. Its value at a write stamps the collections
    /// that write names (`collection_versions`), and the resident derived
    /// indexes of a collection are current while their stamp matches.
    write_version: AtomicU64,
    collection_versions: RwLock<HashMap<String, u64>>,
    update_watches: cognigraph_core::UpdateWatches,
    write_watches: cognigraph_core::WriteWatches,
    quantized_gates: crate::build_gate::BuildGates,
    adjacency_gates: crate::build_gate::BuildGates,
    quantized: RwLock<HashMap<String, std::sync::Arc<QuantizedIndex>>>,
    sidecars: RwLock<HashMap<String, std::sync::Arc<VectorSidecar>>>,
    sidecar_rebuilds: AtomicU64,
    /// Lazily built tantivy indexes, keyed by collection + field set.
    text_indexes: text_index_save::TextIndexCache,
    /// One build per index identity at a time.
    text_index_gates: std::sync::Arc<crate::build_gate::BuildGates>,
    text_index_builds: AtomicU64,
    /// The adjacency index of each edge collection that was read, kept
    /// current by the writes to it; see `adjacency_upkeep.rs`.
    adjacency: RwLock<adjacency_upkeep::KeptIndexes>,
    /// Builds of the quantized vector and adjacency indexes — diagnostics
    /// and tests.
    quantized_builds: AtomicU64,
    adjacency_builds: AtomicU64,
    /// (from, to, relation_type) -> edge key per edge collection: the
    /// upsert lookup in O(1). Unlike the version-stamped derivatives this
    /// uses per-collection invalidation and `upsert_edge` maintains it
    /// across its own writes — an upsert-heavy ingest loop must not
    /// invalidate its own index. Any other write to the collection drops
    /// the entry; the next upsert rebuilds it.
    triples: RwLock<HashMap<String, TripleIndex>>,
    storage_mode: StorageMode,
    doc_cache: Option<std::sync::Mutex<DocCache>>,
    #[cfg(test)]
    paged_pause: std::sync::Mutex<Option<paged_tests::Pause>>,
    /// Tests: make the next storage commit fail before it writes anything.
    #[cfg(test)]
    fail_next_commit: std::sync::atomic::AtomicBool,
    /// Tests: whether the last commit wrote a collection catalog row.
    #[cfg(test)]
    last_commit_wrote_catalog: std::sync::atomic::AtomicBool,
    /// Tests: filtered listings answered by scanning the collection.
    #[cfg(test)]
    filtered_scans: AtomicU64,
    /// Scans of all vectors for the nearest rows, some of which pass a filter.
    #[cfg(test)]
    nearest_scans: AtomicU64,
}

/// (from, to, relation_type) → edge key for one edge collection.
type TripleIndex = HashMap<(String, String, String), String>;

/// Int8-quantized embeddings for one collection: a two-stage search scans
/// these (4x smaller, integer dot products), then re-ranks the oversampled
/// candidates with exact f64 cosine — returned scores are always exact.
struct QuantizedIndex {
    version: u64,
    entries: Vec<QuantizedEntry>,
}

struct QuantizedEntry {
    key: String,
    model: Option<String>,
    /// Dequantization scale (max |component| / 127).
    scale: f64,
    /// Exact f64 vector norm, precomputed.
    norm: f64,
    values: Vec<i8>,
}

fn quantize(vector: &[f64]) -> (Vec<i8>, f64, f64) {
    let max_abs = vector.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let scale = if max_abs == 0.0 { 1.0 } else { max_abs / 127.0 };
    let values = vector
        .iter()
        .map(|v| (v / scale).round().clamp(-127.0, 127.0) as i8)
        .collect();
    let norm = vector.iter().map(|v| v * v).sum::<f64>().sqrt();
    (values, scale, norm)
}

#[derive(Debug, Default)]
struct NativeState {
    collections: HashMap<String, BTreeMap<String, Value>>,
    /// Embedded mode: the stored vectors of the resident documents, packed
    /// beside them (see `vectors.rs`).
    vectors: vectors::Vectors,
    /// Paged mode: resident key sets instead of resident documents.
    keys: HashMap<String, std::collections::BTreeSet<String>>,
    collection_types: HashMap<String, CollectionType>,
    /// Index definitions per collection, names resolved.
    indexes: crate::storage_indexes::IndexDefs,
    /// Unique index entries mirrored from redb: collection -> index -> value key -> doc key.
    unique: crate::storage_indexes::UniqueEntries,
    /// Every holder of a value more than one stored row holds under a
    /// unique index; see `shared_holders.rs`.
    shared: shared_holders::SharedHolders,
    /// Built non-unique index entries; see `indexes.rs`.
    lookups: indexes::Lookups,
    /// Entries of indexes in the order of their values; see `ordered.rs`.
    ordered: ordered::OrderedIndexes,
    /// The store as it is published, while a commit makes it newer, for the
    /// modes that read rows from it.
    /// The sole writer sets this before unlocking for commit and clears it
    /// under the publication lock on either success or failure.
    before_commit: Option<std::sync::Arc<redb::ReadTransaction>>,
    /// The store identity of the last published commit. Readers compare
    /// derived structures against this, never against the store directly,
    /// because a commit becomes durable before its memory change is
    /// published.
    published: Published,
}

/// Store identity as of the last publication (persistent backends only).
#[derive(Debug, Default)]
struct Published {
    generation: u32,
    revision: Option<uuid::Uuid>,
    collections: HashMap<String, uuid::Uuid>,
}

impl Published {
    fn load(store: &RedbStore, names: impl Iterator<Item = String>) -> Result<Self> {
        let mut collections = HashMap::new();
        for name in names {
            let revision = store.collection_revision(&name)?;
            collections.insert(name, revision);
        }
        Ok(Self {
            generation: store.data_generation()?,
            revision: Some(store.data_revision()?),
            collections,
        })
    }

    fn record(&mut self, ops: &[StoreOp<'_>], committed: crate::storage::Committed) {
        self.generation = committed.generation;
        self.revision = Some(committed.revision);
        for op in ops {
            if matches!(op, StoreOp::DropCollection { .. }) {
                self.collections.remove(op.collection());
            } else {
                self.collections
                    .insert(op.collection().to_string(), committed.revision);
            }
        }
    }

    /// Mirrors `RedbStore::collection_revision`: the store-wide revision for
    /// a collection without its own.
    fn collection_revision(&self, collection: &str) -> Result<uuid::Uuid> {
        let own = self.collections.get(collection).copied();
        own.or(self.revision)
            .ok_or_else(|| CogniGraphError::BackendError("no published store revision".into()))
    }
}

/// The exclusive write session: the writer mutex for its whole length and
/// the state write lock except while `persist` commits.
struct StateWriter<'a> {
    _writer: std::sync::MutexGuard<'a, ()>,
    state: Option<std::sync::RwLockWriteGuard<'a, NativeState>>,
}

impl std::ops::Deref for StateWriter<'_> {
    type Target = NativeState;
    fn deref(&self) -> &NativeState {
        self.state
            .as_ref()
            .expect("state lock held outside a commit")
    }
}

impl std::ops::DerefMut for StateWriter<'_> {
    fn deref_mut(&mut self) -> &mut NativeState {
        self.state
            .as_mut()
            .expect("state lock held outside a commit")
    }
}

impl NativeBackend {
    /// Pure in-memory backend (no durability).
    pub fn new() -> Self {
        Self::default()
    }

    /// Persistent backend: creates or opens a redb database at `path` and
    /// loads it into memory.
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self> {
        Self::open_with_mode(path, VectorMode::Embedded)
    }

    /// Persistent backend with an explicit vector mode. In `Sidecar` mode
    /// in-memory documents (and search results) do not carry `embedding`.
    pub fn open_with_mode(
        path: impl AsRef<std::path::Path>,
        vector_mode: VectorMode,
    ) -> Result<Self> {
        Self::open_with_modes(path, vector_mode, StorageMode::Resident, 256 * 1024 * 1024)
    }

    /// Full-control constructor. Paged storage requires sidecar vectors
    /// (embedded f64 vectors would defeat the paging).
    pub fn open_with_modes(
        path: impl AsRef<std::path::Path>,
        vector_mode: VectorMode,
        storage_mode: StorageMode,
        cache_bytes: usize,
    ) -> Result<Self> {
        Self::open_store(path, vector_mode, storage_mode, cache_bytes, None)
    }

    /// Like [`Self::open_with_modes`], with an explicit redb page-cache size.
    /// A process holding several stores gives each its share of one budget;
    /// without it every store may grow the redb default page cache.
    pub fn open_with_budget(
        path: impl AsRef<std::path::Path>,
        vector_mode: VectorMode,
        storage_mode: StorageMode,
        cache_bytes: usize,
        page_cache_bytes: usize,
    ) -> Result<Self> {
        Self::open_store(
            path,
            vector_mode,
            storage_mode,
            cache_bytes,
            Some(page_cache_bytes),
        )
    }

    fn open_store(
        path: impl AsRef<std::path::Path>,
        vector_mode: VectorMode,
        storage_mode: StorageMode,
        cache_bytes: usize,
        page_cache_bytes: Option<usize>,
    ) -> Result<Self> {
        if storage_mode == StorageMode::Paged && vector_mode != VectorMode::Sidecar {
            return Err(CogniGraphError::ValidationError(
                "paged storage mode requires COGNIGRAPH_VECTOR_MODE=sidecar".into(),
            ));
        }
        let store = RedbStore::open_with_page_cache(path.as_ref(), page_cache_bytes)?;
        let (indexes, unique) = store.load_indexes()?;
        // The resident tree never holds a stored vector. Embedded mode keeps
        // them packed beside the tree. Sidecar mode leaves them to the store
        // and does not read them.
        let mut resident = NativeState::default();
        let (keys, collection_types) = if storage_mode == StorageMode::Paged {
            store.load_keys()?
        } else {
            let embedded = vector_mode == VectorMode::Embedded;
            let collection_types = store.load_each(embedded, |collection, key, doc, vector| {
                resident.put_split(collection, key, doc, vector);
            })?;
            for name in collection_types.keys() {
                resident.collections.entry(name.clone()).or_default();
            }
            (HashMap::new(), collection_types)
        };
        let (collections, vectors) = (resident.collections, resident.vectors);
        let published = Published::load(&store, collection_types.keys().cloned())?;
        lifecycle::sweep_derivatives(path.as_ref(), store.database_id(), collection_types.keys());
        let backend = Self {
            update_watches: Default::default(),
            write_watches: Default::default(),
            writer: Default::default(),
            state: RwLock::new(NativeState {
                collections,
                vectors,
                keys,
                collection_types,
                indexes,
                unique,
                shared: Default::default(),
                lookups: Default::default(),
                ordered: Default::default(),
                before_commit: None,
                published,
            }),
            storage_mode,
            doc_cache: (storage_mode == StorageMode::Paged)
                .then(|| std::sync::Mutex::new(DocCache::new(cache_bytes))),
            #[cfg(test)]
            paged_pause: Default::default(),
            #[cfg(test)]
            fail_next_commit: Default::default(),
            #[cfg(test)]
            last_commit_wrote_catalog: Default::default(),
            #[cfg(test)]
            filtered_scans: Default::default(),
            #[cfg(test)]
            nearest_scans: Default::default(),
            store: Some(std::sync::Arc::new(store)),
            vector_mode,
            db_path: Some(path.as_ref().to_path_buf()),
            write_version: AtomicU64::new(0),
            collection_versions: RwLock::new(HashMap::new()),
            quantized_gates: crate::build_gate::BuildGates::default(),
            adjacency_gates: crate::build_gate::BuildGates::default(),
            quantized: RwLock::new(HashMap::new()),
            sidecars: RwLock::new(HashMap::new()),
            sidecar_rebuilds: AtomicU64::new(0),
            text_index_saves: Default::default(),
            text_indexes: Default::default(),
            text_index_gates: Default::default(),
            text_index_builds: AtomicU64::new(0),
            adjacency: RwLock::new(HashMap::new()),
            quantized_builds: AtomicU64::new(0),
            adjacency_builds: AtomicU64::new(0),
            triples: RwLock::new(HashMap::new()),
        };
        backend.verify_vector_constraints()?;
        Ok(backend)
    }

    fn paged(&self) -> bool {
        self.storage_mode == StorageMode::Paged
    }

    fn require_store(&self) -> Result<&RedbStore> {
        self.store
            .as_deref()
            .ok_or_else(|| CogniGraphError::BackendError("paged mode requires storage".into()))
    }

    /// Snapshot the entire backend as a JSON document (see
    /// `docs/architecture/native-storage.md` for the shape). A store-backed backend
    /// reads it from one store read transaction, so it is consistent without
    /// the state lock; see `export_chunks`.
    pub async fn export_json(&self) -> Result<Value> {
        if self.store.is_some() {
            let mut text = Vec::new();
            for chunk in self.export_chunks(None)? {
                text.extend_from_slice(&chunk?);
            }
            return serde_json::from_slice(&text).map_err(|e| {
                CogniGraphError::BackendError(format!("snapshot export is not valid JSON: {e}"))
            });
        }
        self.memory_snapshot()
    }

    /// The in-memory snapshot, built under the state lock.
    fn memory_snapshot(&self) -> Result<Value> {
        let state = self.read_state()?;
        let mut collections = Map::new();
        for (name, docs) in &state.collections {
            let collection_type = match state.collection_types.get(name) {
                Some(CollectionType::Edge) => "edge",
                _ => "document",
            };
            let documents: Map<String, Value> = docs
                .keys()
                .filter_map(|key| Some((key.clone(), state.whole_document(name, key)?)))
                .collect();
            collections.insert(
                name.clone(),
                Self::snapshot_entry(&state, name, collection_type, documents),
            );
        }
        Ok(json!({ "collections": collections }))
    }

    /// The snapshot as chunks of JSON text. With a store (resident, sidecar
    /// or paged) they are read from one redb read transaction, taking no
    /// state lock, and one document at a time gets its vector back; in-memory,
    /// the snapshot is built under the state lock and written out one document
    /// at a time.
    pub fn export_chunks(
        &self,
        filter: Option<cognigraph_core::snapshot::DocumentFilter>,
    ) -> Result<cognigraph_core::snapshot::SnapshotChunks> {
        if let Some(store) = &self.store {
            return Ok(Box::new(store.export_chunks(filter)?));
        }
        let mut snapshot = self.memory_snapshot()?;
        if let Some(filter) = filter {
            filter.retain(&mut snapshot);
        }
        Ok(cognigraph_core::snapshot::value_chunks(snapshot))
    }

    /// One snapshot collection; `indexes` is present only when declared.
    fn snapshot_entry(
        state: &NativeState,
        name: &str,
        collection_type: &str,
        documents: Map<String, Value>,
    ) -> Value {
        let mut entry = json!({ "type": collection_type, "documents": documents });
        if let Some(defs) = state.indexes.get(name)
            && !defs.is_empty()
        {
            entry["indexes"] = json!(defs);
        }
        entry
    }

    fn triples_invalidate(&self, collection: &str) {
        if let Ok(mut triples) = self.triples.write() {
            triples.remove(collection);
        }
    }

    /// The edge key for (from, to, relation_type), building the collection's
    /// triple index on demand. Must be called with the state write lock held
    /// (every writer takes it, so the index cannot go stale mid-flight).
    fn triple_key(
        &self,
        state: &NativeState,
        collection_name: &str,
        from: &str,
        to: &str,
        relation_type: &str,
    ) -> Result<Option<String>> {
        let triple = (from.to_string(), to.to_string(), relation_type.to_string());
        let mut triples = self
            .triples
            .write()
            .map_err(|_| CogniGraphError::BackendError("triple index lock poisoned".into()))?;
        if let Some(index) = triples.get(collection_name) {
            return Ok(index.get(&triple).cloned());
        }
        let mut index: TripleIndex = HashMap::new();
        let mut add = |key: &str, edge: &Value| {
            let (Some(f), Some(t)) = (
                edge.get("_from").and_then(Value::as_str),
                edge.get("_to").and_then(Value::as_str),
            ) else {
                return;
            };
            let r = edge
                .get("relation_type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // First occurrence wins, matching the old linear scan order.
            index
                .entry((f.to_string(), t.to_string(), r.to_string()))
                .or_insert_with(|| key.to_string());
        };
        if self.paged() {
            if let Some(store) = &self.store {
                // A failed read leaves no index behind, rather than a partial one.
                store.for_each_document(collection_name, Form::Read, |key, edge| {
                    add(&key, &edge);
                    Ok(())
                })?;
            }
        } else if let Some(edges) = state.collections.get(collection_name) {
            for (key, edge) in edges {
                add(key, edge);
            }
        }
        let found = index.get(&triple).cloned();
        triples.insert(collection_name.to_string(), index);
        Ok(found)
    }

    /// Record a just-written edge in the collection's triple index (no-op
    /// when the index was never built). State write lock must be held.
    fn triple_record(
        &self,
        collection_name: &str,
        from: &str,
        to: &str,
        relation_type: &str,
        key: &str,
    ) {
        if let Ok(mut triples) = self.triples.write()
            && let Some(index) = triples.get_mut(collection_name)
        {
            index
                .entry((from.to_string(), to.to_string(), relation_type.to_string()))
                .or_insert_with(|| key.to_string());
        }
    }

    /// The whole document as it is stored.
    fn stored_document(
        &self,
        state: &NativeState,
        collection: &str,
        key: &str,
    ) -> Result<Option<Value>> {
        if self.paged() || self.vector_mode == VectorMode::Sidecar {
            let known = state
                .keys
                .get(collection)
                .is_some_and(|keys| keys.contains(key))
                || state
                    .collections
                    .get(collection)
                    .is_some_and(|docs| docs.contains_key(key));
            return match (&self.store, known) {
                (Some(store), true) => store.get_document_raw(collection, key),
                _ => Ok(None),
            };
        }
        Ok(state.whole_document(collection, key))
    }

    /// Write-through: commit to durable storage (when present) before the
    /// caller mutates memory. Every write path calls it once, inside its
    /// write session. The state lock is released for the commit itself, so
    /// readers keep the published state meanwhile; the writer mutex keeps
    /// other writers out, so the state the caller validated is unchanged when
    /// the lock is taken back. Stamps and the published store identity change
    /// only after a successful commit, under the lock, together with the
    /// caller's memory change. A failed commit leaves all of them untouched.
    fn persist<'a>(&'a self, session: &mut StateWriter<'a>, ops: &[StoreOp<'_>]) -> Result<()> {
        // Every write path ends here, with or without a store behind it, so
        // this is where a document that could not be read back, a key a
        // persistent store could not hold, or a new collection no document id
        // or persistent store could address, is refused. A store held in
        // memory applies the same rules, so whatever it exports another mode
        // can import. Nothing has been committed or counted yet.
        for op in ops {
            match op {
                StoreOp::PutDocument {
                    collection,
                    key,
                    doc,
                    vector,
                } => {
                    let marked = doc.get(vectors::MARKER).is_some();
                    debug_assert!(
                        !marked || *vector == VectorWrite::Kept,
                        "a caller's vector marker reached storage: {collection}/{key}"
                    );
                    debug_assert!(
                        doc.get(vectors::EMBEDDING).is_none() || *vector == VectorWrite::Given,
                        "a vector would be stored in its document: {collection}/{key}"
                    );
                    crate::storage::check_name(key)?;
                    crate::storage::check_document_depth(collection, key, doc)?
                }
                StoreOp::PutCollection { name, .. }
                    if !session
                        .state
                        .as_ref()
                        .is_some_and(|state| state.collection_types.contains_key(*name)) =>
                {
                    cognigraph_core::validate_collection_name(name)?
                }
                _ => {}
            }
        }
        self.write_watches
            .check(ops.iter().filter_map(|op| match op {
                StoreOp::PutDocument {
                    collection, key, ..
                }
                | StoreOp::DeleteDocument { collection, key } => Some((*collection, *key)),
                _ => None,
            }))?;
        let Some(store) = &self.store else {
            self.record_collection_writes(session, ops);
            return Ok(());
        };
        if self.vector_mode == VectorMode::Sidecar {
            session.before_commit = Some(store.snapshot()?.transaction());
        }
        session.state = None;
        let committed = self.commit(store, ops);
        session.state =
            Some(self.state.write().map_err(|_| {
                CogniGraphError::BackendError("native backend lock poisoned".into())
            })?);
        session.before_commit = None;
        let committed = committed?;
        self.record_collection_writes(session, ops);
        session.published.record(ops, committed);
        self.sidecars_after_commit(ops, committed.revision);
        Ok(())
    }

    /// The storage commit, run without the state lock.
    fn commit(
        &self,
        store: &std::sync::Arc<RedbStore>,
        ops: &[StoreOp<'_>],
    ) -> Result<crate::storage::Committed> {
        #[cfg(test)]
        {
            self.pause_paged_test(paged_tests::PausePoint::Commit);
            if self
                .fail_next_commit
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return Err(CogniGraphError::BackendError(
                    "injected commit failure".into(),
                ));
            }
        }
        let committed = store.apply_shared(ops)?;
        #[cfg(test)]
        {
            self.last_commit_wrote_catalog.store(
                committed.catalog_rows > 0,
                std::sync::atomic::Ordering::SeqCst,
            );
            self.pause_paged_test(paged_tests::PausePoint::Committed);
        }
        Ok(committed)
    }

    fn read_state(&self) -> Result<std::sync::RwLockReadGuard<'_, NativeState>> {
        self.state
            .read()
            .map_err(|_| CogniGraphError::BackendError("native backend lock poisoned".into()))
    }

    /// Open a write session: the writer mutex, then the state write lock.
    fn write_state(&self) -> Result<StateWriter<'_>> {
        let poisoned = || CogniGraphError::BackendError("native backend lock poisoned".into());
        let writer = self.writer.lock().map_err(|_| poisoned())?;
        let state = self.state.write().map_err(|_| poisoned())?;
        Ok(StateWriter {
            _writer: writer,
            state: Some(state),
        })
    }
}
