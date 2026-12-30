//! Snapshot import, all or nothing: every collection, index definition and
//! document is checked under the write lock before anything is written,
//! and the whole snapshot is then stored in one commit.

use std::borrow::Cow;
use std::collections::HashMap;

use cognigraph_core::{CogniGraphError, CollectionType, IndexDef, Result};
use serde_json::Value;

use crate::storage::StoreOp;
use crate::storage_rows::VectorWrite;

use super::helpers::collection_mut;
use super::{NativeBackend, NativeState, indexes};

/// One collection of the snapshot, checked against the target.
struct Planned<'a> {
    name: &'a str,
    collection_type: CollectionType,
    /// The target has no such collection yet.
    created: bool,
    /// Definitions the target does not hold yet, named.
    definitions: Vec<IndexDef>,
    documents: Vec<(&'a str, Cow<'a, Value>)>,
}

/// Definitions staged in memory for the checks, and what to undo.
struct Staged {
    collection: String,
    had_definitions: bool,
    definitions_before: usize,
    had_unique: bool,
    unique_names: Vec<String>,
}

/// Staged definitions taken out of memory until the commit is published.
struct Held {
    collection: String,
    definitions: Vec<IndexDef>,
    unique: Vec<(String, HashMap<String, String>)>,
}

type Delta = (indexes::Entries, indexes::Entries);

impl NativeBackend {
    /// Import a snapshot produced by `export_json`, creating collections and
    /// index definitions and overwriting documents with the same keys. The
    /// import is refused, with nothing written, when a document states
    /// another identity or is not an object, an edge lacks `_from` or `_to`,
    /// a collection exists with the other type, an index definition
    /// conflicts with a declared one, or a unique value is taken (by a row
    /// the import keeps or by another row of the import).
    pub async fn import_json(&self, data: &Value) -> Result<()> {
        let Some(collections) = data.get("collections").and_then(Value::as_object) else {
            return Err(CogniGraphError::ValidationError(
                "import payload must contain a `collections` object".into(),
            ));
        };
        cognigraph_core::snapshot::check_document_identity(collections)?;
        let mut state = self.write_state()?;
        let plan = collections
            .iter()
            .map(|(name, entry)| plan_collection(&state, name, entry))
            .collect::<Result<Vec<_>>>()?;

        // New definitions take part in the document checks, so they are
        // staged in memory for them and taken out again before the commit:
        // readers see nothing of the import until it is published.
        let mut staged = Vec::new();
        let checked = self
            .stage_definitions(&mut state, &plan, &mut staged)
            .and_then(|()| self.check_documents(&state, &plan));
        let held = unstage(&mut state, staged);
        let deltas = checked?;

        {
            let mut ops = Vec::new();
            for planned in plan.iter().filter(|planned| planned.created) {
                ops.push(StoreOp::PutCollection {
                    name: planned.name,
                    collection_type: planned.collection_type,
                });
            }
            for held in &held {
                for def in &held.definitions {
                    ops.push(StoreOp::PutIndex {
                        collection: &held.collection,
                        name: def.name.as_deref().unwrap_or_default(),
                        def,
                    });
                }
                for (index, map) in &held.unique {
                    for (value_key, doc_key) in map {
                        ops.push(StoreOp::PutIndexEntry {
                            collection: &held.collection,
                            index,
                            value_key,
                            doc_key,
                        });
                    }
                }
            }
            let rows = plan
                .iter()
                .flat_map(|planned| {
                    planned
                        .documents
                        .iter()
                        .map(move |(key, doc)| (planned.name, *key, doc))
                })
                .zip(&deltas);
            for ((collection, key, doc), (removed, added)) in rows {
                ops.push(StoreOp::PutDocument {
                    collection,
                    key,
                    doc,
                    vector: VectorWrite::Given,
                });
                ops.extend(indexes::ops(collection, key, removed, added));
            }
            self.persist(&mut state, &ops)?;
        }

        for planned in plan.iter().filter(|planned| planned.created) {
            state
                .collection_types
                .insert(planned.name.to_string(), planned.collection_type);
            if self.paged() {
                state.keys.entry(planned.name.to_string()).or_default();
            } else {
                collection_mut(&mut state, planned.name, planned.collection_type);
            }
        }
        for held in held {
            state
                .indexes
                .entry(held.collection.clone())
                .or_default()
                .extend(held.definitions);
            state
                .unique
                .entry(held.collection)
                .or_default()
                .extend(held.unique);
        }
        let mut deltas = deltas.iter();
        for planned in &plan {
            for (key, doc) in &planned.documents {
                let (removed, added) = deltas.next().expect("one delta per document");
                indexes::apply(&mut state, planned.name, key, removed, added);
                if self.paged() {
                    let stored = self.without_vector(doc.clone().into_owned());
                    state
                        .keys
                        .entry(planned.name.to_string())
                        .or_default()
                        .insert(key.to_string());
                    self.cache_put(planned.name, key, &stored);
                } else {
                    collection_mut(&mut state, planned.name, planned.collection_type);
                    let keep = self.keeps_vectors();
                    state.put_resident(planned.name, key, doc.clone().into_owned(), keep);
                }
            }
            // Under the write lock, after the writes: an edge upsert cannot
            // rebuild the triple index from the rows before the import.
            self.triples_invalidate(planned.name);
        }
        Ok(())
    }

    /// Put the plan's new definitions in memory, with the unique entries
    /// they hold over the rows the target has now. `staged` records what to
    /// undo, also when a definition is refused part way.
    fn stage_definitions(
        &self,
        state: &mut NativeState,
        plan: &[Planned<'_>],
        staged: &mut Vec<Staged>,
    ) -> Result<()> {
        for planned in plan
            .iter()
            .filter(|planned| !planned.definitions.is_empty())
        {
            let collection = planned.name.to_string();
            staged.push(Staged {
                had_definitions: state.indexes.contains_key(&collection),
                definitions_before: state.indexes.get(&collection).map_or(0, Vec::len),
                had_unique: state.unique.contains_key(&collection),
                unique_names: Vec::new(),
                collection: collection.clone(),
            });
            for def in &planned.definitions {
                let unique = def
                    .unique
                    .then(|| self.unique_entries_over_rows(state, &collection, def))
                    .transpose()?;
                state
                    .indexes
                    .entry(collection.clone())
                    .or_default()
                    .push(def.clone());
                if let Some(map) = unique {
                    let name = indexes::index_name(def);
                    state
                        .unique
                        .entry(collection.clone())
                        .or_default()
                        .insert(name.clone(), map);
                    staged
                        .last_mut()
                        .expect("pushed above")
                        .unique_names
                        .push(name);
                }
            }
        }
        Ok(())
    }

    /// Every document's index delta, in plan order, checked against the
    /// rows the import keeps and the rows written before it in the import.
    fn check_documents(&self, state: &NativeState, plan: &[Planned<'_>]) -> Result<Vec<Delta>> {
        let mut shadow: indexes::Shadow = Default::default();
        let mut deltas = Vec::new();
        for planned in plan {
            for (key, doc) in &planned.documents {
                let previous = self.draft_of(state, planned.name, key)?;
                let removed = previous
                    .map(|old| indexes::entries_of(state, planned.name, &old.doc))
                    .unwrap_or_default();
                let added = indexes::check(state, &shadow, planned.name, key, doc)?;
                indexes::shadow_write(&mut shadow, state, planned.name, key, &removed, &added);
                deltas.push((removed, added));
            }
        }
        Ok(deltas)
    }
}

/// Check one collection of the snapshot against the target.
fn plan_collection<'a>(
    state: &NativeState,
    name: &'a str,
    entry: &'a Value,
) -> Result<Planned<'a>> {
    let collection_type = match entry.get("type").and_then(Value::as_str) {
        Some("edge") => CollectionType::Edge,
        _ => CollectionType::Document,
    };
    let existing = state.collection_types.get(name).copied().or_else(|| {
        (state.collections.contains_key(name) || state.keys.contains_key(name))
            .then_some(CollectionType::Document)
    });
    if let Some(existing) = existing
        && existing != collection_type
    {
        return Err(CogniGraphError::ValidationError(format!(
            "snapshot collection `{name}` has type {}; the target's has type {}",
            collection_type.as_str(),
            existing.as_str()
        )));
    }
    let mut definitions: Vec<IndexDef> = Vec::new();
    for def in entry
        .get("indexes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let def: IndexDef = serde_json::from_value(def.clone()).map_err(|e| {
            CogniGraphError::ValidationError(format!("snapshot index on `{name}` is invalid: {e}"))
        })?;
        // A definition over the read marker, which an export taken by an
        // earlier release copied from a store written before v2.9.45, holds
        // nothing and answers nothing: it is skipped, not declared.
        if indexes::reads_marker(&def) {
            tracing::warn!(
                collection = name,
                index = indexes::index_name(&def),
                "snapshot index reads `_vector`, which is a read marker and no field of a document; it is skipped"
            );
            continue;
        }
        // A definition an earlier release stored under a generated name that
        // a declaration refuses is named, so it can be renamed in the
        // snapshot.
        let resolved = indexes::index_name(&def);
        if matches!(resolved.as_str(), "." | "..") {
            return Err(CogniGraphError::ValidationError(format!(
                "snapshot index `{resolved}` on `{name}` uses a reserved name; rename it in the snapshot"
            )));
        }
        if !indexes::portable_name(&resolved) {
            return Err(CogniGraphError::ValidationError(format!(
                "snapshot index `{}` on `{name}` has a name that contains `/` or NUL; \
                 rename it in the snapshot",
                resolved.escape_debug()
            )));
        }
        let Some(stored) = NativeBackend::new_definition(state, name, Some(collection_type), &def)?
        else {
            continue;
        };
        match definitions.iter().find(|d| d.name == stored.name) {
            Some(same) if *same == stored => {}
            Some(_) => {
                return Err(CogniGraphError::ValidationError(format!(
                    "snapshot index `{}` on `{name}` is declared twice with different definitions",
                    indexes::index_name(&stored)
                )));
            }
            None => definitions.push(stored),
        }
    }
    let mut documents = Vec::new();
    if let Some(docs) = entry.get("documents").and_then(Value::as_object) {
        for (key, given) in docs {
            let mut doc = cognigraph_core::snapshot::identified_document(name, key, given)?;
            if doc.get(super::vectors::MARKER).is_some() {
                super::vectors::drop_marker(doc.to_mut());
            }
            if let Some(problem) = super::helpers::shape_problem(collection_type, &doc) {
                return Err(CogniGraphError::ValidationError(format!(
                    "snapshot document `{key}` in `{name}`: {problem}"
                )));
            }
            documents.push((key.as_str(), doc));
        }
    }
    Ok(Planned {
        name,
        collection_type,
        created: !state.collection_types.contains_key(name),
        definitions,
        documents,
    })
}

/// Take the staged definitions out of memory, keeping them for publication.
fn unstage(state: &mut NativeState, staged: Vec<Staged>) -> Vec<Held> {
    staged
        .into_iter()
        .map(|staged| {
            let definitions = state
                .indexes
                .get_mut(&staged.collection)
                .map(|defs| defs.split_off(staged.definitions_before))
                .unwrap_or_default();
            if !staged.had_definitions {
                state.indexes.remove(&staged.collection);
            }
            let mut unique = Vec::new();
            if let Some(per_index) = state.unique.get_mut(&staged.collection) {
                for name in staged.unique_names {
                    if let Some(map) = per_index.remove(&name) {
                        unique.push((name, map));
                    }
                }
            }
            if !staged.had_unique {
                state.unique.remove(&staged.collection);
            }
            Held {
                collection: staged.collection,
                definitions,
                unique,
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
