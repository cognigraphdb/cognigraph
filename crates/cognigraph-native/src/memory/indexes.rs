//! Unique constraints on document collections, and the entries of indexes.
//!
//! A unique index maps a canonical value key to the document key that holds
//! it. Definitions and entries persist in redb (`storage_indexes.rs`) and are
//! mirrored in `NativeState` for O(1) checks under the write lock, in every
//! storage mode. Checks run before the store transaction; entries are
//! written in the same transaction as the document.
//!
//! A non-unique index maps a value key to every document key holding it.
//! Only its definition persists: its entries are built from the documents
//! the first time a filter can use it (`candidates.rs`), and from then on
//! every write keeps them current, in the same places it keeps unique entries.
//! The entries in order of either kind of index (`ordered.rs`) are built and
//! kept in the same way.

use std::collections::{BTreeSet, HashMap};

use cognigraph_core::{CogniGraphError, CollectionType, IndexDef, IndexType, Result};
use serde_json::Value;

use crate::row_form::Form;
use crate::storage::StoreOp;

use super::candidates::lookup_built;
use super::ordered::Values;
use super::shared_holders::{holders, is_shared, release};

use super::{NativeBackend, NativeState};

/// What a document contributes to one index.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    index: String,
    held: Held,
}

/// Under what a document stands in an index.
#[derive(Debug, Clone)]
enum Held {
    /// The value key of a unique index.
    Unique(String),
    /// The value key of a non-unique index.
    Shared(String),
    /// The values of an index of either kind that is kept in order.
    InOrder(Values),
}

impl Entry {
    /// The value key when the index is unique.
    fn unique(&self) -> Option<&str> {
        match &self.held {
            Held::Unique(value_key) => Some(value_key),
            _ => None,
        }
    }
}

/// The unique entries: index and value key.
fn unique(entries: &Entries) -> impl Iterator<Item = (&str, &str)> {
    let unique = |entry: &'_ Entry| entry.unique().is_some();
    entries
        .iter()
        .filter(move |entry| unique(entry))
        .filter_map(|entry| Some((entry.index.as_str(), entry.unique()?)))
}

/// The entries one document contributes.
pub(super) type Entries = Vec<Entry>;

/// Built non-unique entries: collection -> index -> value key -> doc keys.
pub(super) type Lookups = HashMap<String, HashMap<String, HashMap<String, BTreeSet<String>>>>;

/// The empty delta, for call sites that only add or only remove.
pub(super) static NONE: Entries = Vec::new();

pub(super) fn index_name(def: &IndexDef) -> String {
    def.resolved_name()
}

/// Resolve a dotted path; `None` when any segment is absent or crosses a
/// non-object. Field names containing `.` are not addressable.
pub(super) fn field_value<'a>(doc: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.')
        .try_fold(doc, |current, segment| current.as_object()?.get(segment))
}

/// The canonical key a document stores under `def`, or `None` when a sparse
/// index exempts it (any field absent or null). Non-sparse indexes store
/// absent fields as null. JSON objects serialize with sorted keys, so the
/// encoding is canonical; numbers keep their integer/float identity.
pub(crate) fn value_key(def: &IndexDef, doc: &Value) -> Option<String> {
    let mut values = Vec::with_capacity(def.fields.len());
    for field in &def.fields {
        let value = field_value(doc, field).cloned().unwrap_or(Value::Null);
        if def.sparse && value.is_null() {
            return None;
        }
        values.push(value);
    }
    serde_json::to_string(&values).ok()
}

/// Whether `def` reads the read marker, which an earlier version let a
/// definition name. The marker is derived on every read and never stored,
/// so no write or build holds an entry for it: such a definition answers no
/// lookup and holds no constraint, and a filter on the marker scans.
pub(crate) fn reads_marker(def: &IndexDef) -> bool {
    def.fields
        .iter()
        .any(|field| field.split('.').next() == Some(super::vectors::MARKER))
}

pub(super) fn validate_definition(def: &IndexDef) -> Result<()> {
    if !matches!(def.index_type, IndexType::Persistent | IndexType::Hash) {
        return Err(CogniGraphError::ValidationError(format!(
            "index type {:?} is not supported; use persistent or hash",
            def.index_type
        )));
    }
    if def.fields.is_empty() || def.fields.iter().any(|f| f.trim().is_empty()) {
        return Err(CogniGraphError::ValidationError(
            "an index needs at least one non-empty field".into(),
        ));
    }
    // The read marker is derived on every read and never stored, so no
    // write can hold an entry for it: an index over it cannot be enforced.
    if reads_marker(def) {
        return Err(CogniGraphError::ValidationError(format!(
            "`{}` is derived on reads and never stored; it cannot be indexed",
            super::vectors::MARKER
        )));
    }
    // The name the definition is stored under, generated from its fields
    // when none is given, is checked as a given one is: an import, a drop
    // over HTTP and the store's keys need it.
    let name = index_name(def);
    if matches!(name.as_str(), "." | "..") {
        return Err(CogniGraphError::ValidationError(
            "index names cannot be `.` or `..`".into(),
        ));
    }
    if !portable_name(&name) {
        return Err(CogniGraphError::ValidationError(match def.name {
            Some(_) => "index names must be non-empty and must not contain `/` or NUL".into(),
            None => format!(
                "the generated index name `{}` contains `/` or NUL; give the index a name",
                name.escape_debug()
            ),
        }));
    }
    Ok(())
}

/// The on-disk naming rules also accept legacy dot names. Loading those
/// definitions must still allow an operator to list and drop them.
pub(super) fn portable_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('\u{0}') && !name.contains('/')
}

fn violation(collection: &str, index: &str, existing: &str) -> CogniGraphError {
    CogniGraphError::UniqueViolation {
        collection: collection.to_string(),
        index: index.to_string(),
        existing: existing.to_string(),
    }
}

/// Whether an index of `collection` that is not unique, or is kept in order,
/// has entries.
pub(super) fn any_built(state: &NativeState, collection: &str) -> bool {
    state.lookups.contains_key(collection) || state.ordered.contains_key(collection)
}

/// Entries a document contributes to every unique index of `collection`
/// and to every other entry set that is built; none to an index over the
/// read marker.
pub(super) fn entries_of(state: &NativeState, collection: &str, doc: &Value) -> Entries {
    let Some(defs) = state.indexes.get(collection) else {
        return Vec::new();
    };
    let mut entries = Vec::with_capacity(defs.len());
    for def in defs.iter().filter(|def| !reads_marker(def)) {
        let index = index_name(def);
        if state.ordered_entries(collection, def).is_some()
            && let Some(values) = Values::of(def, doc)
        {
            entries.push(Entry {
                index: index.clone(),
                held: Held::InOrder(values),
            });
        }
        if (def.unique || lookup_built(state, collection, &index))
            && let Some(value_key) = value_key(def, doc)
        {
            let held = if def.unique {
                Held::Unique(value_key)
            } else {
                Held::Shared(value_key)
            };
            entries.push(Entry { index, held });
        }
    }
    entries
}

/// In-flight holders for one batch: every row that holds a value after the
/// batch's earlier operations, for each value they touched. An empty set is
/// a value freed within the batch.
pub(super) type Shadow = HashMap<(String, String, String), BTreeSet<String>>;

/// Check `doc` (to be stored as `key`) against the stored entries plus the
/// batch shadow; returns the entries it will contribute.
pub(super) fn check(
    state: &NativeState,
    shadow: &Shadow,
    collection: &str,
    key: &str,
    doc: &Value,
) -> Result<Entries> {
    let entries = entries_of(state, collection, doc);
    for (index, vk) in unique(&entries) {
        // A row that already holds the value may keep it, beside any other
        // holder of a value shared before the constraint covered it; any
        // other row holding it refuses the write.
        let current = match shadow.get(&(collection.to_string(), index.to_string(), vk.to_string()))
        {
            Some(pending) => pending.clone(),
            None => holders(state, collection, index, vk),
        };
        let other = (!current.contains(key))
            .then(|| current.first().cloned())
            .flatten();
        if let Some(holder) = other {
            return Err(violation(collection, index, &holder));
        }
    }
    Ok(entries)
}

/// Record a write in the batch shadow: `key` stops holding its old values
/// and holds its new ones. Another row that holds an old value keeps it.
pub(super) fn shadow_write(
    shadow: &mut Shadow,
    state: &NativeState,
    collection: &str,
    key: &str,
    removed: &Entries,
    added: &Entries,
) {
    for entry in unique(removed) {
        pending(shadow, state, collection, entry).remove(key);
    }
    for entry in unique(added) {
        pending(shadow, state, collection, entry).insert(key.to_string());
    }
}

/// The batch's holders of `entry`'s value, starting from the stored ones.
fn pending<'a>(
    shadow: &'a mut Shadow,
    state: &NativeState,
    collection: &str,
    (index, value_key): (&str, &str),
) -> &'a mut BTreeSet<String> {
    shadow
        .entry((collection.into(), index.into(), value_key.into()))
        .or_insert_with(|| holders(state, collection, index, value_key))
}

/// Store operations for one document's unique entry delta: deletes before
/// puts so an unchanged value nets to a put. Other entries are not stored.
pub(super) fn ops<'a>(
    collection: &'a str,
    key: &'a str,
    removed: &'a Entries,
    added: &'a Entries,
) -> Vec<StoreOp<'a>> {
    let mut ops = Vec::with_capacity(removed.len() + added.len());
    for (index, value_key) in unique(removed) {
        ops.push(StoreOp::DeleteIndexEntry {
            collection,
            index,
            value_key,
        });
    }
    for (index, value_key) in unique(added) {
        ops.push(StoreOp::PutIndexEntry {
            collection,
            index,
            value_key,
            doc_key: key,
        });
    }
    ops
}

/// Mirror a committed entry delta into the resident maps.
pub(super) fn apply(
    state: &mut NativeState,
    collection: &str,
    key: &str,
    removed: &Entries,
    added: &Entries,
) {
    let keeps = |entry| unique(added).any(|kept| kept == entry);
    for (index, vk) in unique(removed) {
        // A row that keeps a shared value goes on holding it beside the
        // others; releasing it first would end the sharing record.
        if keeps((index, vk)) && is_shared(state, collection, index, vk) {
            continue;
        }
        release(state, collection, index, vk, key);
    }
    for (index, vk) in unique(added) {
        // A shared value keeps its record; the row that writes it already
        // holds it, so it may stand as the recorded holder.
        state
            .unique
            .entry(collection.to_string())
            .or_default()
            .entry(index.to_string())
            .or_default()
            .insert(vk.to_string(), key.to_string());
    }
    let mut lookups = state.lookups.get_mut(collection);
    let mut ordered = state.ordered.get_mut(collection);
    for Entry { index, held } in removed {
        match held {
            Held::Unique(_) => {}
            Held::Shared(value_key) => {
                let Some(map) = lookups.as_mut().and_then(|built| built.get_mut(index)) else {
                    continue;
                };
                if let Some(holders) = map.get_mut(value_key) {
                    holders.remove(key);
                    if holders.is_empty() {
                        map.remove(value_key);
                    }
                }
            }
            Held::InOrder(values) => {
                if let Some(entries) = ordered.as_mut().and_then(|built| built.get_mut(index)) {
                    entries.remove(values.clone(), key);
                }
            }
        }
    }
    for Entry { index, held } in added {
        match held {
            Held::Unique(_) => {}
            Held::Shared(value_key) => {
                if let Some(map) = lookups.as_mut().and_then(|built| built.get_mut(index)) {
                    map.entry(value_key.clone())
                        .or_default()
                        .insert(key.to_string());
                }
            }
            Held::InOrder(values) => {
                if let Some(entries) = ordered.as_mut().and_then(|built| built.get_mut(index)) {
                    entries.insert(values.clone(), key);
                }
            }
        }
    }
}

impl NativeBackend {
    /// The named definition to record for `def` on `collection` (of
    /// `collection_type`), or `None` when the same definition is already
    /// declared. A unique definition on an edge collection, or another
    /// definition under the same name, is refused.
    pub(super) fn new_definition(
        state: &NativeState,
        collection: &str,
        collection_type: Option<CollectionType>,
        def: &IndexDef,
    ) -> Result<Option<IndexDef>> {
        validate_definition(def)?;
        let name = index_name(def);
        let stored = IndexDef {
            name: Some(name.clone()),
            ..def.clone()
        };
        // Unique constraints are a document-collection contract; non-unique
        // declarations are recorded for any collection (internal callers
        // declare them on edge collections).
        if stored.unique && collection_type == Some(CollectionType::Edge) {
            return Err(CogniGraphError::ValidationError(format!(
                "unique indexes are declared on document collections; `{collection}` is an edge collection"
            )));
        }
        match state
            .indexes
            .get(collection)
            .and_then(|defs| defs.iter().find(|d| d.name.as_deref() == Some(&name)))
        {
            Some(existing) if *existing == stored => Ok(None),
            Some(_) => Err(CogniGraphError::ValidationError(format!(
                "index `{name}` on `{collection}` already exists with a different definition"
            ))),
            None => Ok(Some(stored)),
        }
    }

    /// The entries a new unique definition `def` (named) holds over the rows
    /// `collection` has now; a duplicate value refuses it.
    pub(super) fn unique_entries_over_rows(
        &self,
        state: &NativeState,
        collection: &str,
        def: &IndexDef,
    ) -> Result<HashMap<String, String>> {
        let name = index_name(def);
        let mut map: HashMap<String, String> = HashMap::new();
        self.for_each_indexed_document(state, collection, Form::for_indexes([def]), |key, doc| {
            if let Some(vk) = value_key(def, doc)
                && let Some(holder) = map.insert(vk, key.to_string())
            {
                return Err(violation(collection, &name, &holder));
            }
            Ok(())
        })?;
        Ok(map)
    }

    pub(super) fn ensure_index_impl(&self, collection: &str, def: &IndexDef) -> Result<()> {
        let mut state = self.write_state()?;
        let collection_type = state.collection_types.get(collection).copied();
        let Some(stored) = Self::new_definition(&state, collection, collection_type, def)? else {
            // The same definition is declared. One a store written before a
            // declaration created its collection left without it gets its
            // collection now, as a first declaration would.
            if collection_type.is_none() {
                self.persist(
                    &mut state,
                    &[StoreOp::PutCollection {
                        name: collection,
                        collection_type: CollectionType::Document,
                    }],
                )?;
                self.record_declared_collection(&mut state, collection);
            }
            return Ok(());
        };
        let name = index_name(&stored);
        // Build the entries over existing rows; any duplicate refuses the
        // whole declaration before anything is persisted.
        let map = if stored.unique {
            self.unique_entries_over_rows(&state, collection, &stored)?
        } else {
            HashMap::new()
        };
        // A declaration on an unknown collection, unique or not, creates it
        // as an empty document collection, so the catalog, the listing,
        // every read, an export and a reopen agree that it exists.
        let known = state.collection_types.contains_key(collection);
        let mut ops = Vec::new();
        if !known {
            ops.push(StoreOp::PutCollection {
                name: collection,
                collection_type: CollectionType::Document,
            });
        }
        ops.push(StoreOp::PutIndex {
            collection,
            name: &name,
            def: &stored,
        });
        let entries: Vec<(&String, &String)> = map.iter().collect();
        for (vk, key) in &entries {
            ops.push(StoreOp::PutIndexEntry {
                collection,
                index: &name,
                value_key: vk,
                doc_key: key,
            });
        }
        self.persist(&mut state, &ops)?;
        if !known {
            self.record_declared_collection(&mut state, collection);
        }
        state
            .indexes
            .entry(collection.to_string())
            .or_default()
            .push(stored);
        if !map.is_empty() || def.unique {
            state
                .unique
                .entry(collection.to_string())
                .or_default()
                .insert(name, map);
        }
        Ok(())
    }

    /// Record in memory the empty document collection a declaration created.
    fn record_declared_collection(&self, state: &mut NativeState, collection: &str) {
        state
            .collection_types
            .insert(collection.to_string(), CollectionType::Document);
        if self.paged() {
            state.keys.entry(collection.to_string()).or_default();
        } else {
            state.collections.entry(collection.to_string()).or_default();
        }
    }

    pub(super) fn list_indexes_impl(&self, collection: &str) -> Result<Vec<IndexDef>> {
        let state = self.read_state()?;
        Ok(state.indexes.get(collection).cloned().unwrap_or_default())
    }

    pub(super) fn drop_index_impl(&self, collection: &str, name: &str) -> Result<bool> {
        let mut state = self.write_state()?;
        let Some(defs) = state.indexes.get_mut(collection) else {
            return Ok(false);
        };
        let Some(position) = defs.iter().position(|d| d.name.as_deref() == Some(name)) else {
            return Ok(false);
        };
        self.persist(&mut state, &[StoreOp::DropIndex { collection, name }])?;
        if let Some(defs) = state.indexes.get_mut(collection) {
            defs.remove(position);
        }
        if let Some(per_collection) = state.unique.get_mut(collection) {
            per_collection.remove(name);
        }
        if let Some(per_collection) = state.shared.get_mut(collection) {
            per_collection.remove(name);
        }
        if let Some(per_collection) = state.lookups.get_mut(collection) {
            per_collection.remove(name);
        }
        if let Some(per_collection) = state.ordered.get_mut(collection) {
            per_collection.remove(name);
        }
        Ok(true)
    }

    /// Forget a collection's definitions and entries after `DropCollection`.
    pub(super) fn indexes_forget_collection(&self, state: &mut NativeState, collection: &str) {
        state.indexes.remove(collection);
        state.unique.remove(collection);
        state.shared.remove(collection);
        state.lookups.remove(collection);
        state.ordered.remove(collection);
    }
}

#[cfg(test)]
#[path = "indexes_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "indexes_pending_tests.rs"]
mod pending_tests;
