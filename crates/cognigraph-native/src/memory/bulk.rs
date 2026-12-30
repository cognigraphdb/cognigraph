//! Verbatim bulk insert for offline importers.
//!
//! Unlike the ordinary write path, documents are stored exactly as given: no
//! `created_at`/`updated_at` stamps and no edge `relation_type`/`confidence`
//! defaults, because an importer must preserve the source's JSON values. Only
//! `_id` is derived from the collection and `_key`, and a read-only `_vector`
//! marker is dropped. Every document is checked
//! under the single write lock (shape, existing and repeated keys, unique
//! constraints against the store and earlier documents in the call) before
//! one store transaction persists them all; a refusal changes nothing.

use cognigraph_core::{CogniGraphError, CollectionType, Result};
use serde_json::{Value, json};

use crate::storage::StoreOp;
use crate::storage_rows::VectorWrite;

use super::helpers::{collection_mut, shape_problem};
use super::{NativeBackend, indexes};

fn prepare(
    collection: &str,
    collection_type: CollectionType,
    mut doc: Value,
) -> Result<(String, Value)> {
    let invalid =
        |message: &str| CogniGraphError::ValidationError(format!("{collection}: {message}"));
    if let Some(problem) = shape_problem(collection_type, &doc) {
        return Err(invalid(&problem));
    }
    let object = doc
        .as_object_mut()
        .ok_or_else(|| invalid("bulk insert documents must be JSON objects"))?;
    let key = match object.get("_key") {
        Some(Value::String(key)) if !key.is_empty() => key.clone(),
        _ => {
            return Err(invalid(
                "bulk insert documents need a non-empty string `_key`",
            ));
        }
    };
    let id = format!("{collection}/{key}");
    if object.get("_id").is_some_and(|given| given != &json!(id)) {
        return Err(invalid(&format!("`_id` of `{key}` must be `{id}`")));
    }
    if collection_type == CollectionType::Edge {
        for end in ["_from", "_to"] {
            if !object.get(end).is_some_and(Value::is_string) {
                return Err(invalid(&format!("edge `{key}` needs a string `{end}`")));
            }
        }
    }
    object.insert("_id".into(), json!(id));
    // The one field not stored as given: the vector marker is read-only.
    super::vectors::drop_marker(&mut doc);
    Ok((key, doc))
}

/// A refused bulk insert: the error, and the position in the call of the
/// document it stopped at when the refusal belongs to one document (shape,
/// existing or repeated key, unique constraint). Nothing was written.
#[derive(Debug)]
pub struct BulkInsertRefusal {
    pub index: Option<usize>,
    pub error: CogniGraphError,
}

impl From<CogniGraphError> for BulkInsertRefusal {
    fn from(error: CogniGraphError) -> Self {
        Self { index: None, error }
    }
}

impl NativeBackend {
    /// Check unique values as an offline importer fills one bulk insert.
    /// The returned closure prepares each row (including the canonical ID)
    /// and tracks values held by preceding rows in this chunk. The caller
    /// checks duplicate primary keys separately and starts a fresh closure
    /// after every flush. No lock is held between calls. This is advisory:
    /// bulk insertion still validates the entire chunk under its write lock.
    pub fn bulk_unique_checker<'a>(
        &'a self,
        collection: &'a str,
    ) -> impl FnMut(Value) -> Result<Value> + 'a {
        let mut shadow = indexes::Shadow::default();
        move |doc| {
            let state = self.read_state()?;
            let kind = *state
                .collection_types
                .get(collection)
                .ok_or_else(|| CogniGraphError::CollectionNotFound(collection.to_string()))?;
            let (key, doc) = prepare(collection, kind, doc)?;
            let added = indexes::check(&state, &shadow, collection, &key, &doc)?;
            indexes::shadow_write(
                &mut shadow,
                &state,
                collection,
                &key,
                &indexes::NONE,
                &added,
            );
            Ok(doc)
        }
    }

    /// Insert `docs` into an existing collection exactly as given, in one
    /// store transaction. Refuses (and writes nothing) if any document is
    /// malformed, its key already exists or repeats within the call, or it
    /// violates a declared unique constraint.
    pub fn bulk_insert(&self, collection: &str, docs: Vec<Value>) -> Result<()> {
        self.bulk_insert_locating(collection, docs)
            .map_err(|refusal| refusal.error)
    }

    /// [`Self::bulk_insert`] that also says which document a refusal stopped
    /// at. Documents are checked in order, so that is the first offending one,
    /// and a caller that moved its documents in need not keep copies to find
    /// it.
    pub fn bulk_insert_locating(
        &self,
        collection: &str,
        docs: Vec<Value>,
    ) -> std::result::Result<(), BulkInsertRefusal> {
        let mut state = self.write_state()?;
        let collection_type = *state
            .collection_types
            .get(collection)
            .ok_or_else(|| CogniGraphError::CollectionNotFound(collection.to_string()))?;
        let mut shadow: indexes::Shadow = Default::default();
        let mut seen = std::collections::HashSet::new();
        let mut planned = Vec::with_capacity(docs.len());
        for (index, doc) in docs.into_iter().enumerate() {
            let at = |error: CogniGraphError| BulkInsertRefusal {
                index: Some(index),
                error,
            };
            let (key, doc) = prepare(collection, collection_type, doc).map_err(at)?;
            let exists = if self.paged() {
                state
                    .keys
                    .get(collection)
                    .is_some_and(|keys| keys.contains(&key))
            } else {
                state
                    .collections
                    .get(collection)
                    .is_some_and(|stored| stored.contains_key(&key))
            };
            if exists || !seen.insert(key.clone()) {
                return Err(at(CogniGraphError::DocumentConflict(format!(
                    "{collection}/{key}"
                ))));
            }
            let added = indexes::check(&state, &shadow, collection, &key, &doc).map_err(at)?;
            indexes::shadow_write(
                &mut shadow,
                &state,
                collection,
                &key,
                &indexes::NONE,
                &added,
            );
            planned.push((key, doc, added));
        }
        if planned.is_empty() {
            return Ok(());
        }

        let mut ops: Vec<StoreOp<'_>> = planned
            .iter()
            .map(|(key, doc, _)| StoreOp::PutDocument {
                collection,
                key,
                doc,
                vector: VectorWrite::Given,
            })
            .collect();
        for (key, _, added) in &planned {
            ops.extend(indexes::ops(collection, key, &indexes::NONE, added));
        }
        self.persist(&mut state, &ops)?;

        self.triples_invalidate(collection);
        for (key, doc, added) in &planned {
            indexes::apply(&mut state, collection, key, &indexes::NONE, added);
            if self.paged() {
                let stored = self.without_vector(doc.clone());
                state
                    .keys
                    .entry(collection.to_string())
                    .or_default()
                    .insert(key.clone());
                self.cache_put(collection, key, &stored);
            } else {
                collection_mut(&mut state, collection, collection_type);
                state.put_resident(collection, key, doc.clone(), self.keeps_vectors());
            }
        }
        Ok(())
    }
}
