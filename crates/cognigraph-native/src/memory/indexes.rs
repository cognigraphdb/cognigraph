//! Unique constraints on document collections, and equality lookups.
//!
//! A unique index maps a canonical value key to the document key that holds
//! it. Definitions and entries persist in redb (`storage_indexes.rs`) and are
//! mirrored in `NativeState` for O(1) checks under the write lock, in every
//! storage mode. Checks run before the store transaction; entries are
//! written in the same transaction as the document.
//!
//! A non-unique index maps a value key to every document key holding it.
//! Only its definition persists: its entries are built from the documents
//! the first time an equality filter can use it, and from then on every
//! write keeps them current, in the same places it keeps unique entries.

use std::collections::{BTreeSet, HashMap};

use cognigraph_core::{
    CogniGraphError, CollectionType, FieldPredicate, IndexDef, IndexType, PredicateOp, Result,
};
use serde_json::Value;

use crate::storage::StoreOp;

use super::{NativeBackend, NativeState};

/// One `(index, value key)` pair a document contributes.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    index: String,
    value_key: String,
    unique: bool,
}

/// The entries one document contributes.
pub(super) type Entries = Vec<Entry>;

/// Built non-unique entries: collection -> index -> value key -> doc keys.
pub(super) type Lookups = HashMap<String, HashMap<String, HashMap<String, BTreeSet<String>>>>;

/// The empty delta, for call sites that only add or only remove.
pub(super) static NONE: Entries = Vec::new();

pub(super) fn index_name(def: &IndexDef) -> String {
    match &def.name {
        Some(name) => name.clone(),
        None if def.unique => format!("{}_unique", def.fields.join("_")),
        None => format!("{}_idx", def.fields.join("_")),
    }
}

/// Resolve a dotted path; `None` when any segment is absent or crosses a
/// non-object. Field names containing `.` are not addressable.
fn field_value<'a>(doc: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.')
        .try_fold(doc, |current, segment| current.as_object()?.get(segment))
}

/// The canonical key a document stores under `def`, or `None` when a sparse
/// index exempts it (any field absent or null). Non-sparse indexes store
/// absent fields as null. JSON objects serialize with sorted keys, so the
/// encoding is canonical; numbers keep their integer/float identity.
pub(super) fn value_key(def: &IndexDef, doc: &Value) -> Option<String> {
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

/// The name `equality_index` reports for a `_key` lookup.
pub(super) const PRIMARY: &str = "primary";

/// Every value key a single-field index can store for a value CGQL
/// equality calls equal to `value`, or `None` when they cannot be listed:
/// null (absent fields read null) and arrays and objects (compared element
/// by element). A number lists each spelling of its exact value: `7` and
/// `7.0`, and only the integer itself above 2^53.
fn equal_value_keys(value: &Value) -> Option<Vec<String>> {
    equal_values(value)?
        .into_iter()
        .map(|v| serde_json::to_string(&[v]).ok())
        .collect()
}

/// The stored values CGQL equality calls equal to `value`, under the same
/// rule as [`equal_value_keys`].
fn equal_values(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::String(_) | Value::Bool(_) => Some(vec![value.clone()]),
        Value::Number(number) => Some(
            cognigraph_core::equal_numbers(number)
                .into_iter()
                .map(Value::Number)
                .collect(),
        ),
        _ => None,
    }
}

/// Whether a predicate path names an index field. A path segment
/// containing `.` names a literal key, which an index field cannot.
fn names_field(path: &[String], field: &str) -> bool {
    !path.is_empty() && !path.iter().any(|segment| segment.contains('.')) && path.join(".") == field
}

/// Every value key of `def` a document matching `predicates` can store, or
/// `None` when some field of `def` has no `==` predicate whose equal values
/// can be listed.
fn covered_value_keys(def: &IndexDef, predicates: &[FieldPredicate]) -> Option<Vec<String>> {
    let mut combinations: Vec<Vec<Value>> = vec![Vec::new()];
    for field in &def.fields {
        let values = predicates
            .iter()
            .filter(|p| p.op == PredicateOp::Eq && names_field(&p.path, field))
            .find_map(|p| equal_values(&p.value))?;
        combinations = combinations
            .into_iter()
            .flat_map(|prefix| {
                values.iter().map(move |value| {
                    let mut combination = prefix.clone();
                    combination.push(value.clone());
                    combination
                })
            })
            .collect();
    }
    combinations
        .iter()
        .map(|values| serde_json::to_string(values).ok())
        .collect()
}

/// The non-unique indexes of `collection` that can answer `predicates`,
/// most fields first (the narrowest candidate set).
pub(super) fn covering_secondary<'a>(
    state: &'a NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
) -> Vec<&'a IndexDef> {
    let mut defs: Vec<&IndexDef> = state
        .indexes
        .get(collection)
        .map(|defs| {
            defs.iter()
                .filter(|def| {
                    !def.unique
                        && !reads_marker(def)
                        && covered_value_keys(def, predicates).is_some()
                })
                .collect()
        })
        .unwrap_or_default();
    defs.sort_by_key(|def| std::cmp::Reverse(def.fields.len()));
    defs
}

/// Whether `def` reads the read marker, which an earlier version let a
/// definition name. The marker is derived on every read and never stored,
/// so no write or build holds an entry for it: such a definition answers no
/// lookup and holds no constraint, and a filter on the marker scans.
pub(super) fn reads_marker(def: &IndexDef) -> bool {
    def.fields
        .iter()
        .any(|field| field.split('.').next() == Some(super::vectors::MARKER))
}

fn lookup_built(state: &NativeState, collection: &str, name: &str) -> bool {
    state
        .lookups
        .get(collection)
        .is_some_and(|per_index| per_index.contains_key(name))
}

/// The single-field index whose field is `path`: a unique one when there is
/// one, else a non-unique one.
fn single_field_index_on<'a>(
    state: &'a NativeState,
    collection: &str,
    path: &[String],
) -> Option<&'a IndexDef> {
    let defs = state.indexes.get(collection)?;
    let on_path = |def: &&IndexDef| {
        def.fields.len() == 1 && names_field(path, &def.fields[0]) && !reads_marker(def)
    };
    defs.iter()
        .filter(on_path)
        .find(|def| def.unique)
        .or_else(|| defs.iter().find(on_path))
}

/// The index an equality on `path` reads, for `value` when it is known.
pub(super) fn equality_index(
    state: &NativeState,
    collection: &str,
    path: &[String],
    value: Option<&Value>,
) -> Option<String> {
    if !state.collection_types.contains_key(collection) {
        return None;
    }
    if path.len() == 1 && path[0] == "_key" {
        return value
            .is_none_or(Value::is_string)
            .then(|| PRIMARY.to_string());
    }
    let def = single_field_index_on(state, collection, path)?;
    if let Some(value) = value {
        equal_value_keys(value)?;
    }
    Some(index_name(def))
}

/// Whether the named index of `collection` answers equality filters: a
/// single-field unique constraint and every non-unique index do, except one
/// over the read marker.
pub(super) fn answers_equality(state: &NativeState, collection: &str, name: &str) -> bool {
    state.indexes.get(collection).is_some_and(|defs| {
        defs.iter().any(|def| {
            def.name.as_deref() == Some(name)
                && !reads_marker(def)
                && (!def.unique || def.fields.len() == 1)
        })
    })
}

/// Keys of the documents that can satisfy `predicates`, read from the
/// primary key (an `==` or an `IN` list on `_key`), a single-field unique
/// index or a built non-unique index whose every field has an `==`
/// predicate, in key order; `None` when no equality can be answered that
/// way and the caller must scan. Candidates are not re-checked here.
pub(super) fn equality_candidates(
    state: &NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
) -> Option<Vec<String>> {
    predicates
        .iter()
        .filter(|p| p.op == PredicateOp::Eq)
        .find_map(|p| {
            if !state.collection_types.contains_key(collection) {
                return None;
            }
            if p.path.len() == 1 && p.path[0] == "_key" {
                return Some(vec![p.value.as_str()?.to_string()]);
            }
            let def = single_field_index_on(state, collection, &p.path)?;
            if !def.unique {
                return None;
            }
            let entries = state
                .unique
                .get(collection)
                .and_then(|per_index| per_index.get(&index_name(def)));
            let mut keys: Vec<String> = equal_value_keys(&p.value)?
                .iter()
                .filter_map(|vk| entries.and_then(|map| map.get(vk)).cloned())
                .collect();
            keys.sort();
            keys.dedup();
            Some(keys)
        })
        .or_else(|| key_membership(state, collection, predicates))
        .or_else(|| secondary_candidates(state, collection, predicates))
}

/// `_key IN [...]`: the listed strings, sorted and once each. Elements that
/// are not strings name no key; a value that is not a list is left to the
/// scan, which matches nothing.
fn key_membership(
    state: &NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
) -> Option<Vec<String>> {
    if !state.collection_types.contains_key(collection) {
        return None;
    }
    let listed = predicates
        .iter()
        .find(|p| p.op == PredicateOp::In && p.path.len() == 1 && p.path[0] == "_key")?
        .value
        .as_array()?;
    let keys = listed
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    Some(keys.into_iter().collect())
}

fn secondary_candidates(
    state: &NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
) -> Option<Vec<String>> {
    covering_secondary(state, collection, predicates)
        .into_iter()
        .find_map(|def| {
            let entries = state.lookups.get(collection)?.get(&index_name(def))?;
            let mut keys = BTreeSet::new();
            for vk in covered_value_keys(def, predicates)? {
                if let Some(holders) = entries.get(&vk) {
                    keys.extend(holders.iter().cloned());
                }
            }
            Some(keys.into_iter().collect())
        })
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
    if let Some(name) = &def.name
        && (name.is_empty() || name.contains('\u{0}') || name.contains('/'))
    {
        return Err(CogniGraphError::ValidationError(
            "index names must be non-empty and must not contain `/` or NUL".into(),
        ));
    }
    Ok(())
}

fn violation(collection: &str, index: &str, existing: &str) -> CogniGraphError {
    CogniGraphError::UniqueViolation {
        collection: collection.to_string(),
        index: index.to_string(),
        existing: existing.to_string(),
    }
}

/// Entries a document contributes to every unique index of `collection`
/// and to every non-unique one whose entries are built; none to one over
/// the read marker.
pub(super) fn entries_of(state: &NativeState, collection: &str, doc: &Value) -> Entries {
    let Some(defs) = state.indexes.get(collection) else {
        return Vec::new();
    };
    defs.iter()
        .filter(|def| !reads_marker(def))
        .filter_map(|def| {
            let index = index_name(def);
            if !def.unique && !lookup_built(state, collection, &index) {
                return None;
            }
            Some(Entry {
                index,
                value_key: value_key(def, doc)?,
                unique: def.unique,
            })
        })
        .collect()
}

/// In-flight overrides for one batch: `Some(key)` = pending holder,
/// `None` = freed within the batch.
pub(super) type Shadow = HashMap<(String, String, String), Option<String>>;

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
    for Entry {
        index,
        value_key: vk,
        ..
    } in entries.iter().filter(|entry| entry.unique)
    {
        let shadowed = shadow.get(&(collection.to_string(), index.clone(), vk.clone()));
        let holder = match shadowed {
            Some(pending) => pending.clone(),
            None => state
                .unique
                .get(collection)
                .and_then(|per_index| per_index.get(index))
                .and_then(|map| map.get(vk))
                .cloned(),
        };
        if let Some(holder) = holder
            && holder != key
        {
            return Err(violation(collection, index, &holder));
        }
    }
    Ok(entries)
}

/// Record a write in the batch shadow: old entries freed, new ones held.
pub(super) fn shadow_write(
    shadow: &mut Shadow,
    collection: &str,
    key: &str,
    removed: &Entries,
    added: &Entries,
) {
    for entry in removed.iter().filter(|entry| entry.unique) {
        shadow.insert(
            (
                collection.into(),
                entry.index.clone(),
                entry.value_key.clone(),
            ),
            None,
        );
    }
    for entry in added.iter().filter(|entry| entry.unique) {
        shadow.insert(
            (
                collection.into(),
                entry.index.clone(),
                entry.value_key.clone(),
            ),
            Some(key.to_string()),
        );
    }
}

/// Store operations for one document's unique entry delta: deletes before
/// puts so an unchanged value nets to a put. Non-unique entries are not
/// stored.
pub(super) fn ops<'a>(
    collection: &'a str,
    key: &'a str,
    removed: &'a Entries,
    added: &'a Entries,
) -> Vec<StoreOp<'a>> {
    let mut ops = Vec::with_capacity(removed.len() + added.len());
    for entry in removed.iter().filter(|entry| entry.unique) {
        ops.push(StoreOp::DeleteIndexEntry {
            collection,
            index: &entry.index,
            value_key: &entry.value_key,
        });
    }
    for entry in added.iter().filter(|entry| entry.unique) {
        ops.push(StoreOp::PutIndexEntry {
            collection,
            index: &entry.index,
            value_key: &entry.value_key,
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
    let per_collection = state.unique.entry(collection.to_string()).or_default();
    for Entry {
        index,
        value_key: vk,
        ..
    } in removed.iter().filter(|entry| entry.unique)
    {
        if let Some(map) = per_collection.get_mut(index)
            && map.get(vk).is_some_and(|holder| holder == key)
        {
            map.remove(vk);
        }
    }
    for Entry {
        index,
        value_key: vk,
        ..
    } in added.iter().filter(|entry| entry.unique)
    {
        per_collection
            .entry(index.clone())
            .or_default()
            .insert(vk.clone(), key.to_string());
    }
    let Some(per_collection) = state.lookups.get_mut(collection) else {
        return;
    };
    for entry in removed.iter().filter(|entry| !entry.unique) {
        if let Some(holders) = per_collection
            .get_mut(&entry.index)
            .and_then(|map| map.get_mut(&entry.value_key))
        {
            holders.remove(key);
            if holders.is_empty() {
                per_collection
                    .get_mut(&entry.index)
                    .map(|map| map.remove(&entry.value_key));
            }
        }
    }
    for entry in added.iter().filter(|entry| !entry.unique) {
        if let Some(map) = per_collection.get_mut(&entry.index) {
            map.entry(entry.value_key.clone())
                .or_default()
                .insert(key.to_string());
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
        self.for_each_stored_document(state, collection, |key, doc| {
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
        // A unique constraint on an unknown collection materializes it as a
        // document collection; a plain declaration never creates one.
        let known = state.collection_types.contains_key(collection);
        let mut ops = Vec::new();
        if !known && stored.unique {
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
        if !known && stored.unique {
            state
                .collection_types
                .insert(collection.to_string(), CollectionType::Document);
            if self.paged() {
                state.keys.entry(collection.to_string()).or_default();
            } else {
                state.collections.entry(collection.to_string()).or_default();
            }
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
        if let Some(per_collection) = state.lookups.get_mut(collection) {
            per_collection.remove(name);
        }
        Ok(true)
    }

    /// Build the entries of the non-unique indexes of `collection` that can
    /// answer `predicates` and are not built yet, from the documents, under
    /// the write lock so no write is missed. Returns whether one can answer.
    pub(super) fn build_lookups(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
    ) -> Result<bool> {
        let pending = |state: &NativeState| -> (bool, Vec<IndexDef>) {
            let covering = covering_secondary(state, collection, predicates);
            let unbuilt = covering
                .iter()
                .filter(|def| !lookup_built(state, collection, &index_name(def)))
                .map(|def| (*def).clone())
                .collect();
            (!covering.is_empty(), unbuilt)
        };
        {
            let state = self.read_state()?;
            let (covered, unbuilt) = pending(&state);
            if !covered || unbuilt.is_empty() {
                return Ok(covered);
            }
        }
        let mut state = self.write_state()?;
        let (covered, unbuilt) = pending(&state);
        if unbuilt.is_empty() {
            return Ok(covered);
        }
        let mut built: Vec<(String, HashMap<String, BTreeSet<String>>)> = unbuilt
            .iter()
            .map(|def| (index_name(def), HashMap::new()))
            .collect();
        self.for_each_stored_document(&state, collection, |key, doc| {
            for (def, (_, map)) in unbuilt.iter().zip(built.iter_mut()) {
                if let Some(vk) = value_key(def, doc) {
                    map.entry(vk).or_default().insert(key.to_string());
                }
            }
            Ok(())
        })?;
        let per_collection = state.lookups.entry(collection.to_string()).or_default();
        for (name, map) in built {
            per_collection.insert(name, map);
        }
        Ok(true)
    }

    /// Forget a collection's definitions and entries after `DropCollection`.
    pub(super) fn indexes_forget_collection(&self, state: &mut NativeState, collection: &str) {
        state.indexes.remove(collection);
        state.unique.remove(collection);
        state.lookups.remove(collection);
    }
}

#[cfg(test)]
#[path = "indexes_tests.rs"]
mod tests;
