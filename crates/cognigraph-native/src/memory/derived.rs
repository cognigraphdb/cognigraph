//! The resident derived read indexes (quantized vectors, adjacency) and the
//! per-collection stamps that decide when every derived index, text included,
//! is current.
//!
//! Each write stamps the collections it names with a fresh value of the
//! process-wide write counter, inside `persist`, under the state write lock.
//! An index is current while its stamp equals its collection's stamp, so a
//! write to one collection leaves the indexes of every other collection
//! alone. A missing index is built once per collection however many readers
//! miss together, and the build holds the state read lock only while it
//! copies what it needs: writers commit while the index is assembled.

use std::collections::HashMap;
use std::sync::atomic::Ordering as AtomicOrdering;
use std::sync::{Arc, RwLock, RwLockReadGuard};

use cognigraph_core::{CogniGraphError, EdgeSource, Result};
use serde_json::Value;

use crate::build_gate::BuildGates;
use crate::storage::StoreOp;

use super::helpers::collection;
use super::{AdjacencyIndex, NativeBackend, NativeState, QuantizedEntry, QuantizedIndex, quantize};

/// How many times a reader rebuilds an index that a write to the same
/// collection made stale before it could use it; after that it builds under
/// the state read lock, as every read did before, so it always finishes.
pub(super) const UNLOCKED_BUILD_ATTEMPTS: usize = 3;

pub(super) trait Stamped {
    fn stamp(&self) -> u64;
}

impl Stamped for QuantizedIndex {
    fn stamp(&self) -> u64 {
        self.version
    }
}

impl Stamped for AdjacencyIndex {
    fn stamp(&self) -> u64 {
        self.version
    }
}

/// One embedding copied out of a stored document.
pub(super) type VectorRow = (String, Option<String>, Vec<f64>);

impl NativeBackend {
    /// The stamp of the last write that named `collection` (0 before any).
    /// Read it under the state read lock when it must match the data: a
    /// writer stamps before it publishes, and holds the write lock through
    /// both.
    pub(super) fn collection_version(&self, collection: &str) -> u64 {
        self.collection_versions
            .read()
            .ok()
            .and_then(|versions| versions.get(collection).copied())
            .unwrap_or(0)
    }

    /// Stamp every collection a write batch names. Called by `persist`.
    pub(super) fn record_collection_writes(&self, ops: &[StoreOp<'_>]) {
        self.update_watches
            .invalidate(ops.iter().filter_map(|op| match op {
                StoreOp::PutDocument {
                    collection, key, ..
                }
                | StoreOp::DeleteDocument { collection, key } => Some((*collection, Some(*key))),
                StoreOp::DropCollection { name } => Some((*name, None)),
                _ => None,
            }));
        let version = self.write_version.fetch_add(1, AtomicOrdering::SeqCst) + 1;
        if let Ok(mut versions) = self.collection_versions.write() {
            for op in ops {
                versions.insert(op.collection().to_string(), version);
            }
        }
    }

    /// The cached index of `collection` if it is current, else the one
    /// `build` makes. Builds of one collection run one at a time; a reader
    /// that waited finds the previous builder's result.
    pub(super) fn derived_index<T: Stamped>(
        &self,
        cache: &RwLock<HashMap<String, Arc<T>>>,
        gates: &BuildGates,
        collection: &str,
        build: impl FnOnce() -> Result<T>,
    ) -> Result<Arc<T>> {
        if let Some(index) = self.current_derived(cache, collection)? {
            return Ok(index);
        }
        gates.exclusive(collection, || {
            if let Some(index) = self.current_derived(cache, collection)? {
                return Ok(index);
            }
            let index = Arc::new(build()?);
            store_derived(cache, collection, index.clone())?;
            Ok(index)
        })
    }

    fn current_derived<T: Stamped>(
        &self,
        cache: &RwLock<HashMap<String, Arc<T>>>,
        collection: &str,
    ) -> Result<Option<Arc<T>>> {
        let version = self.collection_version(collection);
        Ok(cache
            .read()
            .map_err(|_| CogniGraphError::BackendError("derived index lock poisoned".into()))?
            .get(collection)
            .filter(|index| index.stamp() == version)
            .cloned())
    }

    /// Resident quantized index of `collection`: the embeddings are copied
    /// under the read lock, then quantized without it.
    pub(super) fn build_quantized(&self, collection_name: &str) -> Result<QuantizedIndex> {
        let (version, rows) = {
            let state = self.read_state()?;
            (
                self.collection_version(collection_name),
                vector_rows(&state, collection_name)?,
            )
        };
        self.quantized_builds.fetch_add(1, AtomicOrdering::Relaxed);
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::QuantizedBuild);
        Ok(quantized_from(version, rows))
    }

    /// Adjacency of an edge collection: from resident documents (copied
    /// under the read lock) or, in paged mode, from a store scan taken after
    /// the stamp was read under the lock.
    pub(super) fn build_adjacency(&self, edge_collection: &str) -> Result<AdjacencyIndex> {
        let mut index = AdjacencyIndex {
            version: 0,
            ..Default::default()
        };
        if self.paged() {
            {
                let state = self.read_state()?;
                if !state.keys.contains_key(edge_collection) {
                    return Err(CogniGraphError::CollectionNotFound(
                        edge_collection.to_string(),
                    ));
                }
                index.version = self.collection_version(edge_collection);
            }
            self.require_store()?
                .for_each_document(edge_collection, |key, edge| {
                    index.add(&key, &edge);
                    Ok(())
                })?;
        } else {
            let state = self.read_state()?;
            let edges = collection(&state, edge_collection)?;
            index.version = self.collection_version(edge_collection);
            for (key, edge) in edges {
                index.add(key, edge);
            }
        }
        self.adjacency_builds.fetch_add(1, AtomicOrdering::Relaxed);
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::AdjacencyBuild);
        Ok(index)
    }

    pub(super) fn quantized_index(&self, collection_name: &str) -> Result<Arc<QuantizedIndex>> {
        self.derived_index(
            &self.quantized,
            &self.quantized_gates,
            collection_name,
            || self.build_quantized(collection_name),
        )
    }

    pub(super) fn adjacency_index(&self, edge_collection: &str) -> Result<Arc<AdjacencyIndex>> {
        self.derived_index(
            &self.adjacency,
            &self.adjacency_gates,
            edge_collection,
            || self.build_adjacency(edge_collection),
        )
    }

    /// The state read lock together with what `build` makes without it, once
    /// `current` finds that it matches the data under the lock. `None` after
    /// `UNLOCKED_BUILD_ATTEMPTS` that writes made stale before they could be
    /// used: the caller builds under the lock.
    pub(super) fn read_with_current<T>(
        &self,
        build: impl Fn() -> Result<T>,
        current: impl Fn(&NativeState, &T) -> bool,
    ) -> Result<(RwLockReadGuard<'_, NativeState>, Option<T>)> {
        for _ in 0..UNLOCKED_BUILD_ATTEMPTS {
            let built = build()?;
            let state = self.read_state()?;
            if current(&state, &built) {
                return Ok((state, Some(built)));
            }
        }
        Ok((self.read_state()?, None))
    }

    /// The index of each listed edge collection, in that order.
    pub(super) fn adjacency_indexes(
        &self,
        edges: &[EdgeSource],
    ) -> Result<Vec<Arc<AdjacencyIndex>>> {
        let indexes = edges
            .iter()
            .map(|edges| self.adjacency_index(&edges.collection));
        indexes.collect()
    }

    /// Whether the `indexes` of all listed edge collections show the data
    /// under the lock, so that a batch over two of them is seen whole or not
    /// at all. A paged commit can reach redb before its stamp is published.
    pub(super) fn adjacency_current(
        &self,
        state: &NativeState,
        edges: &[EdgeSource],
        indexes: &[Arc<AdjacencyIndex>],
    ) -> bool {
        edges.iter().zip(indexes).all(|(edges, index)| {
            !state.committing.contains(&edges.collection)
                && self.collection_version(&edges.collection) == index.version
        })
    }

    /// Build under the caller's read lock and publish: the last resort when
    /// writes to the collection keep outrunning unlocked builds.
    pub(super) fn quantized_index_locked(
        &self,
        state: &NativeState,
        collection_name: &str,
    ) -> Result<Arc<QuantizedIndex>> {
        let index = Arc::new(quantized_from(
            self.collection_version(collection_name),
            vector_rows(state, collection_name)?,
        ));
        self.quantized_builds.fetch_add(1, AtomicOrdering::Relaxed);
        store_derived(&self.quantized, collection_name, index.clone())?;
        Ok(index)
    }

    /// The current adjacency of a resident edge collection, built under the
    /// caller's read lock when the cached one is stale.
    pub(super) fn adjacency_index_locked(
        &self,
        state: &NativeState,
        edge_collection: &str,
    ) -> Result<Arc<AdjacencyIndex>> {
        let edges = collection(state, edge_collection)?;
        if let Some(index) = self.current_derived(&self.adjacency, edge_collection)? {
            return Ok(index);
        }
        let mut index = AdjacencyIndex {
            version: self.collection_version(edge_collection),
            ..Default::default()
        };
        for (key, edge) in edges {
            index.add(key, edge);
        }
        self.adjacency_builds.fetch_add(1, AtomicOrdering::Relaxed);
        let index = Arc::new(index);
        store_derived(&self.adjacency, edge_collection, index.clone())?;
        Ok(index)
    }
}

/// Publish unless a newer index of the collection is already cached (stamps
/// only grow, so an older one can only be a slow build).
fn store_derived<T: Stamped>(
    cache: &RwLock<HashMap<String, Arc<T>>>,
    collection: &str,
    index: Arc<T>,
) -> Result<()> {
    let mut cache = cache
        .write()
        .map_err(|_| CogniGraphError::BackendError("derived index lock poisoned".into()))?;
    if cache
        .get(collection)
        .is_none_or(|current| current.stamp() <= index.stamp())
    {
        cache.insert(collection.to_string(), index);
    }
    Ok(())
}

impl AdjacencyIndex {
    fn intern(&mut self, vertex: &str) -> usize {
        if let Some(id) = self.ids.get(vertex) {
            return *id;
        }
        let name: Arc<str> = vertex.into();
        let id = self.vertices.len();
        self.ids.insert(name.clone(), id);
        self.vertices.push(super::AdjacentVertex {
            name,
            outbound: Vec::new(),
            inbound: Vec::new(),
        });
        id
    }

    fn add(&mut self, key: &str, edge: &Value) {
        let id = self.edges.len();
        let from = edge
            .get("_from")
            .and_then(Value::as_str)
            .map(|v| self.intern(v));
        let to = edge
            .get("_to")
            .and_then(Value::as_str)
            .map(|v| self.intern(v));
        if let Some(v) = from {
            self.vertices[v].outbound.push(id);
        }
        if let Some(v) = to {
            self.vertices[v].inbound.push(id);
        }
        self.edges.push(super::IndexedEdge {
            key: key.to_owned(),
            from,
            to,
            confidence: super::helpers::confidence(edge),
        });
    }

    /// How many edges leave or enter `vertex`.
    pub(super) fn degree(&self, vertex: &str, outbound: bool) -> usize {
        self.ids.get(vertex).map_or(0, |&id| {
            let vertex = &self.vertices[id];
            if outbound {
                vertex.outbound.len()
            } else {
                vertex.inbound.len()
            }
        })
    }

    pub(super) fn adjacent(
        &self,
        vertex: &str,
        outbound: bool,
    ) -> impl Iterator<Item = &super::IndexedEdge> {
        let ids = self.ids.get(vertex).map(|&id| {
            let v = &self.vertices[id];
            if outbound { &v.outbound } else { &v.inbound }
        });
        ids.into_iter().flatten().map(|&id| {
            #[cfg(test)]
            VISITED.set(VISITED.get() + 1);
            &self.edges[id]
        })
    }
}

/// The embedded-mode vectors of `collection` with their documents' model
/// names, in key order.
fn vector_rows(state: &NativeState, collection_name: &str) -> Result<Vec<VectorRow>> {
    let docs = collection(state, collection_name)?;
    let Some(vectors) = state.vectors.get(collection_name) else {
        return Ok(Vec::new());
    };
    Ok(docs
        .iter()
        .filter_map(|(key, doc)| {
            let vector = vectors.get(key)?.numbers()?.into_owned();
            // Out of range rows are kept in the store but never scored.
            if !cognigraph_core::scoring::embedding_in_range(&vector) {
                return None;
            }
            let model = doc
                .get("model_name")
                .and_then(Value::as_str)
                .map(str::to_string);
            Some((key.clone(), model, vector))
        })
        .collect())
}

fn quantized_from(version: u64, rows: Vec<VectorRow>) -> QuantizedIndex {
    let entries = rows
        .into_iter()
        .map(|(key, model, vector)| {
            let (values, scale, norm) = quantize(&vector);
            QuantizedEntry {
                key,
                model,
                scale,
                norm,
                values,
            }
        })
        .collect();
    QuantizedIndex { version, entries }
}

#[cfg(test)]
thread_local! {
    pub(super) static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
