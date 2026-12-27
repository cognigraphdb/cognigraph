//! Write accepted collections into the staging store and resolve edges.

use std::collections::BTreeSet;
use std::path::Path;

use cognigraph_core::{CogniGraphError, CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::{BulkInsertRefusal, NativeBackend, StorageMode, VectorMode};
use serde_json::Value;

use super::options::Limits;
use super::records::{self, Budget, Collection};
use super::report::{Constraint, Problem};

/// Documents per store transaction, and a byte ceiling for one chunk.
const CHUNK_DOCUMENTS: usize = 1000;
const CHUNK_BYTES: u64 = 8 << 20;
pub(super) const RESOLVE_PAGE: usize = 1000;
/// Unresolved edges listed per edge collection; past it one
/// `unresolved_edges_truncated` problem carries the total.
pub(crate) const UNRESOLVED_EDGE_REPORT_LIMIT: usize = 100;
/// Paged storage keeps key sets and this many cached document bytes in RAM.
const CACHE_BYTES: usize = 64 << 20;

/// A contract rejection, or a failure of the importer's own I/O or storage.
#[derive(Debug)]
pub(crate) enum Failure {
    Rejected(Problem),
    Internal(String),
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        Failure::Rejected(problem)
    }
}

fn internal(e: CogniGraphError) -> Failure {
    Failure::Internal(e.to_string())
}

/// Documents waiting for one store transaction, with their keys kept apart
/// so a refusal can be named after the documents were moved into the store.
#[derive(Default)]
struct Chunk {
    keys: Vec<String>,
    docs: Vec<Value>,
    bytes: u64,
}

pub(crate) struct Loader {
    pub backend: NativeBackend,
    runtime: tokio::runtime::Runtime,
}

impl Loader {
    pub fn open(store: &Path) -> Result<Self, String> {
        let backend = NativeBackend::open_with_modes(
            store,
            VectorMode::Sidecar,
            StorageMode::Paged,
            CACHE_BYTES,
        )
        .map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { backend, runtime })
    }

    /// Move the chunk's documents into one store transaction. The store
    /// checks them in file order and names the first it refuses, so no copy
    /// is kept to locate it.
    fn flush(&self, name: &str, chunk: &mut Chunk) -> Result<(), Failure> {
        if chunk.docs.is_empty() {
            return Ok(());
        }
        let docs = std::mem::take(&mut chunk.docs);
        let result = self.backend.bulk_insert_locating(name, docs);
        let keys = std::mem::take(&mut chunk.keys);
        chunk.bytes = 0;
        let BulkInsertRefusal { index, error } = match result {
            Ok(()) => return Ok(()),
            Err(refusal) => refusal,
        };
        let key = index.and_then(|index| keys.get(index));
        let code = match &error {
            CogniGraphError::UniqueViolation { .. } => "unique_violation",
            CogniGraphError::DocumentConflict(_) => "duplicate_key",
            _ => return Err(internal(error)),
        };
        match key {
            Some(key) => Err(Problem::new(code).collection(name).key(key).into()),
            None => Err(internal(error)),
        }
    }

    /// Create the collection, declare its carried constraints, stream its
    /// documents in. Returns the number of documents written.
    pub fn load(
        &self,
        directory: &Path,
        files: &[String],
        collection: &Collection<'_>,
        constraints: &[Constraint],
        limits: &Limits,
        budget: &mut Budget,
    ) -> Result<u64, Failure> {
        let kind = if collection.edge {
            CollectionType::Edge
        } else {
            CollectionType::Document
        };
        self.runtime
            .block_on(self.backend.ensure_collection(collection.name, kind))
            .map_err(internal)?;
        for constraint in constraints {
            let definition = IndexDef {
                index_type: IndexType::Persistent,
                fields: constraint.fields.clone(),
                unique: true,
                sparse: constraint.sparse,
                name: Some(constraint.name.clone()),
            };
            self.runtime
                .block_on(self.backend.ensure_index(collection.name, &definition))
                .map_err(internal)?;
        }
        let mut chunk = Chunk::default();
        let mut written = 0u64;
        let mut check_unique = self.backend.bulk_unique_checker(collection.name);
        records::read(
            directory,
            files,
            collection,
            limits,
            budget,
            |key, doc, bytes| {
                // Stop at the first refusal, before charging a later line's
                // bytes or counting the rejected row's revision. Refunding
                // read-ahead would weaken the dump-wide expansion limit.
                let doc = if constraints.is_empty() {
                    doc
                } else {
                    check_unique(doc).map_err(|error| match error {
                        CogniGraphError::UniqueViolation { .. } => Failure::Rejected(
                            Problem::new("unique_violation")
                                .collection(collection.name)
                                .key(&key),
                        ),
                        _ => internal(error),
                    })?
                };
                // The record's bytes in the dump stand in for its size.
                chunk.bytes += bytes;
                chunk.keys.push(key);
                chunk.docs.push(doc);
                if chunk.docs.len() >= CHUNK_DOCUMENTS || chunk.bytes >= CHUNK_BYTES {
                    let size = chunk.docs.len() as u64;
                    check_unique = self.backend.bulk_unique_checker(collection.name);
                    self.flush(collection.name, &mut chunk)?;
                    written += size;
                }
                Ok(())
            },
        )?;
        drop(check_unique);
        let size = chunk.docs.len() as u64;
        self.flush(collection.name, &mut chunk)?;
        Ok(written + size)
    }

    /// Every edge of every loaded edge collection must point at a document of
    /// a loaded collection; edges into a collection that failed are skipped.
    /// Each edge collection is read once in key order through a key cursor,
    /// and each end is checked against the key set without reading the
    /// target. The first `UNRESOLVED_EDGE_REPORT_LIMIT` unresolved edges of a
    /// collection are listed; past that one `unresolved_edges_truncated`
    /// problem carries the collection's total.
    pub fn resolve(
        &self,
        edges: &[String],
        loaded: &BTreeSet<String>,
        failed: &BTreeSet<String>,
    ) -> Result<Vec<Problem>, Failure> {
        let fields = ["_key", "_from", "_to"].map(String::from);
        let mut problems = Vec::new();
        for name in edges {
            let mut after: Option<String> = None;
            let mut unresolved = 0u64;
            loop {
                let page = self
                    .runtime
                    .block_on(self.backend.list_documents_after_key(
                        name,
                        after.as_deref(),
                        &fields,
                        RESOLVE_PAGE,
                    ))
                    .map_err(internal)?;
                for edge in &page {
                    if !self.edge_resolves(edge, loaded, failed)? {
                        unresolved += 1;
                        if unresolved <= UNRESOLVED_EDGE_REPORT_LIMIT as u64 {
                            let key = edge.get("_key").and_then(Value::as_str).unwrap_or_default();
                            problems
                                .push(Problem::new("unresolved_edge").collection(name).key(key));
                        }
                    }
                }
                if page.len() < RESOLVE_PAGE {
                    break;
                }
                after = page
                    .last()
                    .and_then(|edge| edge.get("_key"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if after.is_none() {
                    return Err(Failure::Internal(format!(
                        "edge collection {name} returned a document without a key"
                    )));
                }
            }
            if unresolved > UNRESOLVED_EDGE_REPORT_LIMIT as u64 {
                problems.push(
                    Problem::new("unresolved_edges_truncated")
                        .collection(name)
                        .count(unresolved),
                );
            }
        }
        Ok(problems)
    }

    fn edge_resolves(
        &self,
        edge: &Value,
        loaded: &BTreeSet<String>,
        failed: &BTreeSet<String>,
    ) -> Result<bool, Failure> {
        for end in ["_from", "_to"] {
            let target = edge.get(end).and_then(Value::as_str).unwrap_or_default();
            let (collection, key) = target.split_once('/').unwrap_or((target, ""));
            if failed.contains(collection) {
                continue;
            }
            let found = loaded.contains(collection)
                && self
                    .backend
                    .contains_document(collection, key)
                    .map_err(internal)?;
            if !found {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
