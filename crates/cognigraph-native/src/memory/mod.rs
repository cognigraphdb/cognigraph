mod backend;
mod batch;
mod bulk;
#[cfg(test)]
mod collection_tests;
#[cfg(test)]
mod commit_tests;
#[cfg(test)]
mod derivative_tests;
mod derived;
mod documents;
mod edges;
#[cfg(test)]
mod edges_tests;
#[cfg(test)]
mod group_commit_tests;
mod helpers;
mod indexes;
mod lifecycle;
#[cfg(test)]
mod lookup_tests;
mod paged;
#[cfg(test)]
mod paged_tests;
#[cfg(test)]
mod paged_text_revision_tests;
mod search;
#[cfg(test)]
mod secondary_lookup_tests;
#[cfg(test)]
mod sidecar_validity_tests;
mod traversal;
mod vector;

use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;
use std::sync::atomic::AtomicU64;

use cognigraph_core::{CogniGraphError, CollectionType, GraphBackend, Result};
use serde_json::{Map, Value, json};

use crate::sidecar::VectorSidecar;
use crate::storage::{RedbStore, StoreOp};

use paged::DocCache;

/// Native backend: memory-primary with optional redb durability.
///
/// All reads are served from memory. When opened with a storage path, every
/// write is committed to redb before the in-memory state mutates — see
/// `docs/native-storage-model.md`.
/// Where embeddings live. `Sidecar` (persistent backends only) strips
/// `embedding` from in-memory documents — redb keeps the truth, searches
/// scan a memory-mapped int8 file. See docs/vector-sidecar-design.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VectorMode {
    #[default]
    Embedded,
    Sidecar,
}

/// Where documents live at read time. `Paged` keeps only key sets in RAM
/// plus a bytes-bounded LRU cache; documents page in from redb. Requires
/// `VectorMode::Sidecar`. See docs/redb-primary-design.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StorageMode {
    #[default]
    Resident,
    Paged,
}

#[derive(Default)]
pub struct NativeBackend {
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
    quantized_gates: crate::build_gate::BuildGates,
    adjacency_gates: crate::build_gate::BuildGates,
    quantized: RwLock<HashMap<String, std::sync::Arc<QuantizedIndex>>>,
    sidecars: RwLock<HashMap<String, std::sync::Arc<VectorSidecar>>>,
    sidecar_rebuilds: AtomicU64,
    /// Lazily built tantivy indexes, keyed by collection + field set.
    text_indexes: RwLock<HashMap<String, lifecycle::CachedText>>,
    /// One build per index identity at a time.
    text_index_gates: crate::build_gate::BuildGates,
    text_index_builds: AtomicU64,
    /// Lazily built adjacency indexes per edge collection.
    adjacency: RwLock<HashMap<String, std::sync::Arc<AdjacencyIndex>>>,
    /// Builds of the resident quantized vector and adjacency indexes —
    /// diagnostics and tests.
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
}

/// (from, to, relation_type) → edge key for one edge collection.
type TripleIndex = HashMap<(String, String, String), String>;

/// Vertex → edge-key lists for one edge collection; a generation-stamped
/// rebuildable derivative like every other index. Traversals become
/// O(degree) instead of O(E) per call.
struct AdjacencyIndex {
    version: u64,
    from: HashMap<String, Vec<String>>,
    to: HashMap<String, Vec<String>>,
}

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
    /// Paged mode: resident key sets instead of resident documents.
    keys: HashMap<String, std::collections::BTreeSet<String>>,
    collection_types: HashMap<String, CollectionType>,
    /// Index definitions per collection, names resolved.
    indexes: crate::storage_indexes::IndexDefs,
    /// Unique index entries mirrored from redb: collection -> index -> value key -> doc key.
    unique: crate::storage_indexes::UniqueEntries,
    /// Built non-unique index entries; see `indexes.rs`.
    lookups: indexes::Lookups,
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
    fn collection_revision(&self, collection: &str) -> Option<uuid::Uuid> {
        self.collections.get(collection).copied().or(self.revision)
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
        let (collections, keys, collection_types) = if storage_mode == StorageMode::Paged {
            let (keys, collection_types) = store.load_keys()?;
            (HashMap::new(), keys, collection_types)
        } else {
            let (mut collections, collection_types) = store.load()?;
            if vector_mode == VectorMode::Sidecar {
                for docs in collections.values_mut() {
                    for doc in docs.values_mut() {
                        if let Value::Object(obj) = doc {
                            obj.remove("embedding");
                        }
                    }
                }
            }
            (collections, HashMap::new(), collection_types)
        };
        let published = Published::load(&store, collection_types.keys().cloned())?;
        lifecycle::sweep_derivatives(path.as_ref(), store.database_id(), collection_types.keys());
        Ok(Self {
            writer: Default::default(),
            state: RwLock::new(NativeState {
                collections,
                keys,
                collection_types,
                indexes,
                unique,
                lookups: Default::default(),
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
            text_indexes: RwLock::new(HashMap::new()),
            text_index_gates: crate::build_gate::BuildGates::default(),
            text_index_builds: AtomicU64::new(0),
            adjacency: RwLock::new(HashMap::new()),
            quantized_builds: AtomicU64::new(0),
            adjacency_builds: AtomicU64::new(0),
            triples: RwLock::new(HashMap::new()),
        })
    }

    /// Adjacency for an edge collection in EITHER storage mode.
    ///
    /// Traversal already had this index (built per mode, in two places); the
    /// filtered-listing path did not, so `FILTER e._to == x` cost a full
    /// collection scan while the equivalent traversal was ~16x faster on the
    /// same rows. Both now come through here.
    fn edge_adjacency(&self, edge_collection: &str) -> Result<std::sync::Arc<AdjacencyIndex>> {
        self.adjacency_index(edge_collection)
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
    /// `docs/native-storage-model.md` for the shape). A store-backed backend
    /// reads it from one store read transaction, so it is consistent without
    /// the state lock; see `export_chunks`.
    pub async fn export_json(&self) -> Result<Value> {
        if self.store.is_some() {
            let mut text = Vec::new();
            for chunk in self.export_chunks()? {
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
            let documents: Map<String, Value> =
                docs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            collections.insert(
                name.clone(),
                Self::snapshot_entry(&state, name, collection_type, documents),
            );
        }
        Ok(json!({ "collections": collections }))
    }

    /// The snapshot as chunks of JSON text. With a store (resident, sidecar
    /// or paged) they are read from one redb read transaction, taking no
    /// state lock and copying stored document text as it is; in-memory, the
    /// snapshot is built under the state lock and written out one document
    /// at a time.
    pub fn export_chunks(&self) -> Result<cognigraph_core::snapshot::SnapshotChunks> {
        if let Some(store) = &self.store {
            return Ok(Box::new(store.export_chunks()?));
        }
        Ok(cognigraph_core::snapshot::value_chunks(
            self.memory_snapshot()?,
        ))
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

    /// Import a snapshot produced by `export_json`, creating collections and
    /// overwriting documents with the same keys. Every document's identity is
    /// checked first, so a document that states another one refuses the
    /// import before anything is written.
    pub async fn import_json(&self, data: &Value) -> Result<()> {
        self.triples_clear();
        let Some(collections) = data.get("collections").and_then(Value::as_object) else {
            return Err(CogniGraphError::ValidationError(
                "import payload must contain a `collections` object".into(),
            ));
        };
        cognigraph_core::snapshot::check_document_identity(collections)?;
        for (name, entry) in collections {
            let collection_type = match entry.get("type").and_then(Value::as_str) {
                Some("edge") => CollectionType::Edge,
                _ => CollectionType::Document,
            };
            self.ensure_collection(name, collection_type).await?;
            if let Some(defs) = entry.get("indexes").and_then(Value::as_array) {
                for def in defs {
                    let def: cognigraph_core::IndexDef = serde_json::from_value(def.clone())
                        .map_err(|e| {
                            CogniGraphError::ValidationError(format!(
                                "snapshot index on `{name}` is invalid: {e}"
                            ))
                        })?;
                    self.ensure_index_impl(name, &def)?;
                }
            }
            let Some(docs) = entry.get("documents").and_then(Value::as_object) else {
                continue;
            };
            let mut state = self.write_state()?;
            for (key, given) in docs {
                let identified = cognigraph_core::snapshot::identified_document(name, key, given)?;
                let doc: &Value = &identified;
                let previous = self.stored_document(&state, name, key)?;
                let removed = previous
                    .as_ref()
                    .map(|old| indexes::entries_of(&state, name, old))
                    .unwrap_or_default();
                let added = indexes::check(&state, &Default::default(), name, key, doc)?;
                let mut ops = vec![StoreOp::PutDocument {
                    collection: name,
                    key,
                    doc,
                }];
                ops.extend(indexes::ops(name, key, &removed, &added));
                self.persist(&mut state, &ops)?;
                indexes::apply(&mut state, name, key, &removed, &added);
                if self.paged() {
                    state
                        .keys
                        .entry(name.clone())
                        .or_default()
                        .insert(key.clone());
                    self.cache_put(name, key, &self.strip_embedding_if_sidecar(doc.clone()));
                } else {
                    state
                        .collections
                        .entry(name.clone())
                        .or_default()
                        .insert(key.clone(), self.strip_embedding_if_sidecar(doc.clone()));
                }
            }
        }
        Ok(())
    }

    fn triples_invalidate(&self, collection: &str) {
        if let Ok(mut triples) = self.triples.write() {
            triples.remove(collection);
        }
    }

    fn triples_clear(&self) {
        if let Ok(mut triples) = self.triples.write() {
            triples.clear();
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
                store.for_each_document(collection_name, |key, edge| {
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

    /// The document as currently stored, for index bookkeeping on overwrite.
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
        Ok(state
            .collections
            .get(collection)
            .and_then(|docs| docs.get(key))
            .cloned())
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
        // this is where a document that could not be read back is refused.
        // Nothing has been committed or counted yet.
        for op in ops {
            if let StoreOp::PutDocument {
                collection,
                key,
                doc,
            } = op
            {
                crate::storage::check_document_depth(collection, key, doc)?;
            }
        }
        let Some(store) = &self.store else {
            self.record_collection_writes(ops);
            return Ok(());
        };
        session.state = None;
        let committed = self.commit(store, ops);
        session.state =
            Some(self.state.write().map_err(|_| {
                CogniGraphError::BackendError("native backend lock poisoned".into())
            })?);
        let committed = committed?;
        self.record_collection_writes(ops);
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
