//! Which documents a filter reads: those an index names for its `==` and
//! `IN` predicates, or all of them. The filter is applied to each document
//! read either way, so the choice changes the work and never the rows.
//!
//! An `==` always uses an index that can answer it. An `IN` list does when
//! its values and the documents they name come to no more than
//! [`lookup_allowance`] of the collection: past that one walk of the
//! collection is cheaper than as many single reads. A list of keys names
//! one document each and is always read by them. A range (`ordered_read.rs`)
//! is read under the same rule, by the index that keeps its field in order.

use std::collections::{BTreeSet, HashMap};
use std::sync::RwLockReadGuard;

use cognigraph_core::{
    CollectionType, FieldPredicate, IndexDef, IndexLookup, PredicateOp, Result, lookup_allowance,
};
use serde_json::Value;

use super::adjacency::AdjacencyIndex;
use super::indexes::{index_name, reads_marker, value_key};
use super::lookup_keys::{
    MAX_LOOKUP_KEYS, compared_values, equal_value_keys, names_field, value_keys,
};
use super::ordered::{Ordered, Values};
use super::ordered_read::{by_range, may_be_narrower, range_index};
use super::{NativeBackend, NativeState};
use crate::row_form::Form;

/// The name reported for a lookup by `_key`.
pub(super) const PRIMARY: &str = "primary";
/// The name reported for a lookup of edges by the vertex at one end.
pub(super) const ADJACENCY: &str = "adjacency";

/// The documents that can match a filter.
pub(super) struct Candidates {
    /// In key order.
    pub keys: Vec<String>,
    /// The index that named them; an empty list needs none.
    pub by: Option<IndexLookup>,
}

/// What the indexes of a collection make of a filter.
enum Named {
    Found(Candidates),
    /// Indexes that can answer and have no entries for it yet.
    Build(Vec<Wanted>),
    Scan,
}

/// Entries to build before an index can answer.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Wanted {
    /// Those `==` is looked up in.
    Equal(IndexDef),
    /// Those in the order of the values.
    Order(IndexDef),
}

pub(super) fn lookup(index: &str, path: &[String]) -> IndexLookup {
    IndexLookup {
        index: index.to_string(),
        field: path.join("."),
    }
}

pub(super) fn lookup_by(def: &IndexDef) -> IndexLookup {
    IndexLookup {
        index: index_name(def),
        field: def.fields.join(", "),
    }
}

pub(super) fn is_key(path: &[String]) -> bool {
    path.len() == 1 && path[0] == "_key"
}

/// Whether a path is an end of an edge, and if so whether edges leave it.
pub(super) fn endpoint(path: &[String]) -> Option<bool> {
    match path {
        [end] if end == "_from" => Some(true),
        [end] if end == "_to" => Some(false),
        _ => None,
    }
}

pub(super) fn lookup_built(state: &NativeState, collection: &str, name: &str) -> bool {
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
    let kind = state.collection_types.get(collection)?;
    let names_text = value.is_none_or(Value::is_string);
    if is_key(path) {
        return names_text.then(|| PRIMARY.to_string());
    }
    if *kind == CollectionType::Edge && endpoint(path).is_some() && names_text {
        return Some(ADJACENCY.to_string());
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
    // A declaration whose collection does not exist answers no read.
    if !state.collection_types.contains_key(collection) {
        return false;
    }
    state.indexes.get(collection).is_some_and(|defs| {
        defs.iter().any(|def| {
            def.name.as_deref() == Some(name)
                && !reads_marker(def)
                && (!def.unique || def.fields.len() == 1)
        })
    })
}

/// The document an `==` on `_key` names, or the holders of a value under a
/// single-field unique index.
fn single_document(
    state: &NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
) -> Option<Candidates> {
    predicates
        .iter()
        .filter(|p| p.op == PredicateOp::Eq)
        .find_map(|p| {
            if is_key(&p.path) {
                return Some(Candidates {
                    keys: vec![p.value.as_str()?.to_string()],
                    by: Some(lookup(PRIMARY, &p.path)),
                });
            }
            let def = single_field_index_on(state, collection, &p.path)?;
            if !def.unique {
                return None;
            }
            let entries = unique_entries(state, collection, def);
            let mut keys: Vec<String> = equal_value_keys(&p.value)?
                .iter()
                .filter_map(|vk| entries.and_then(|map| map.get(vk)).cloned())
                .collect();
            keys.sort();
            keys.dedup();
            Some(Candidates {
                keys,
                by: Some(lookup_by(def)),
            })
        })
}

fn unique_entries<'a>(
    state: &'a NativeState,
    collection: &str,
    def: &IndexDef,
) -> Option<&'a HashMap<String, String>> {
    state.unique.get(collection)?.get(&index_name(def))
}

/// The non-unique indexes whose every field the filter compares, with the
/// values to look up, most fields first (the narrowest set of documents).
/// Without `lists` every field has an `==`; with it at least one is
/// compared with an `IN` list. No index is offered that would look up more
/// than `most` value keys.
fn covering<'a>(
    state: &'a NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
    lists: bool,
    most: usize,
) -> Vec<(&'a IndexDef, Vec<Vec<Value>>)> {
    let mut found: Vec<(&IndexDef, Vec<Vec<Value>>)> = state
        .indexes
        .get(collection)
        .into_iter()
        .flatten()
        .filter(|def| !def.unique && !reads_marker(def))
        .filter_map(|def| Some((def, compared_values(def, predicates, lists, most)?)))
        .collect();
    found.sort_by_key(|(def, _)| std::cmp::Reverse(def.fields.len()));
    found
}

/// The first of `covering` with entries and room for its documents in
/// `most`, and those. Without one, those that have no entries yet are to be
/// built.
fn read<'a>(
    state: &'a NativeState,
    collection: &str,
    covering: &[(&'a IndexDef, Vec<Vec<Value>>)],
    most: usize,
) -> std::result::Result<Option<Holders<'a>>, Vec<Wanted>> {
    let mut missing = Vec::new();
    for (def, values) in covering {
        let entries = state
            .lookups
            .get(collection)
            .and_then(|per_index| per_index.get(&index_name(def)));
        let Some(entries) = entries else {
            missing.push(Wanted::Equal((*def).clone()));
            continue;
        };
        let found = value_keys(values)
            .and_then(|keys| held(&keys, |vk| entries.get(vk).into_iter().flatten(), most));
        if let Some(found) = found {
            return Ok(Some((def, found)));
        }
    }
    if missing.is_empty() {
        Ok(None)
    } else {
        Err(missing)
    }
}

/// The documents `value_keys` name through `holders`, or `None` once the
/// keys and the documents come to more than `most`.
fn held<'a, I: IntoIterator<Item = &'a String>>(
    value_keys: &[String],
    holders: impl Fn(&str) -> I,
    most: usize,
) -> Option<Vec<&'a String>> {
    let mut left = most.checked_sub(value_keys.len())?;
    let mut keys = Vec::new();
    for value_key in value_keys {
        for key in holders(value_key) {
            left = left.checked_sub(1)?;
            keys.push(key);
        }
    }
    Some(keys)
}

/// An index and the documents it names, in no order.
type Holders<'a> = (&'a IndexDef, Vec<&'a String>);

/// A document holds one value under an index, so no key comes twice.
fn in_order((def, mut keys): Holders<'_>) -> Named {
    keys.sort_unstable();
    Named::Found(Candidates {
        keys: keys.into_iter().cloned().collect(),
        by: Some(lookup_by(def)),
    })
}

/// The vertices a filter names for an end of an edge.
struct Ends<'p> {
    /// The one an `==` names.
    one: Option<(&'p FieldPredicate, bool, &'p str)>,
    /// Those of each `IN` list. A list with anything but strings is left to
    /// the scan.
    lists: Vec<(&'p FieldPredicate, bool, BTreeSet<&'p str>)>,
}

impl<'p> Ends<'p> {
    fn of(predicates: &'p [FieldPredicate]) -> Self {
        let ends = || {
            let end = |p: &'p FieldPredicate| Some((p, endpoint(&p.path)?));
            predicates.iter().filter_map(end)
        };
        Self {
            one: ends()
                .filter(|(p, _)| p.op == PredicateOp::Eq)
                .find_map(|(p, outbound)| Some((p, outbound, p.value.as_str()?))),
            lists: ends()
                .filter(|(p, _)| p.op == PredicateOp::In)
                .filter_map(|(p, outbound)| {
                    let vertices = p.value.as_array()?.iter().map(Value::as_str);
                    Some((p, outbound, vertices.collect::<Option<_>>()?))
                })
                .collect(),
        }
    }

    /// Whether the edge index can answer for no more than `most` vertices.
    fn wanted(&self, most: usize) -> bool {
        self.one.is_some() || self.lists.iter().any(|(_, _, list)| list.len() <= most)
    }

    /// The edges at the one vertex: on a collection of 17,600 edges a scan
    /// cost some 49 ms for each outer row and this some 3 ms.
    fn at_one(&self, index: &AdjacencyIndex) -> Option<Candidates> {
        let (p, outbound, vertex) = self.one?;
        let edges = index.adjacent(vertex, outbound);
        Some(Candidates {
            keys: edges.map(|edge| edge.key.to_string()).collect(),
            by: Some(lookup(ADJACENCY, &p.path)),
        })
    }

    /// The edges at any vertex of a list, when the vertices and the edges
    /// come to no more than `most`.
    fn at_any(&self, index: &AdjacencyIndex, most: usize) -> Option<Candidates> {
        self.lists.iter().find_map(|(p, outbound, vertices)| {
            let mut left = most.checked_sub(vertices.len())?;
            for vertex in vertices {
                left = left.checked_sub(index.degree(vertex, *outbound))?;
            }
            let edges = vertices.iter().flat_map(|v| index.adjacent(v, *outbound));
            let mut keys: Vec<String> = edges.map(|edge| edge.key.to_string()).collect();
            keys.sort_unstable();
            let by = Some(lookup(ADJACENCY, &p.path));
            Some(Candidates { keys, by })
        })
    }
}

/// What the entries of `state`, and the index of its edges when the filter
/// wants it, say of a filter.
fn named(
    state: &NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
    ends: &Ends<'_>,
    adjacency: Option<&AdjacencyIndex>,
) -> Named {
    let Some(documents) = state.document_count(collection) else {
        return Named::Scan;
    };
    // Nothing is in an empty list, nor within no range.
    let empty = predicates.iter().find(|p| {
        matches!(p.op, PredicateOp::In | PredicateOp::Within)
            && p.value.as_array().is_some_and(Vec::is_empty)
    });
    if let Some(p) = empty {
        let by = if p.op == PredicateOp::In {
            let index = equality_index(state, collection, &p.path, None);
            index.map(|index| lookup(&index, &p.path))
        } else {
            range_index(state, collection, predicates)
        };
        let keys = Vec::new();
        return Named::Found(Candidates { keys, by });
    }
    if let Some(edges) = adjacency.and_then(|index| ends.at_one(index)) {
        return Named::Found(edges);
    }
    if let Some(found) = single_document(state, collection, predicates) {
        return Named::Found(found);
    }

    // An `==` on every field of a non-unique index.
    let exact = covering(state, collection, predicates, false, MAX_LOOKUP_KEYS);
    let exact = match read(state, collection, &exact, usize::MAX) {
        Ok(exact) => exact,
        Err(missing) => return Named::Build(missing),
    };

    // A list is read when it names fewer documents than that.
    let fewer = exact.as_ref().map_or(usize::MAX, |(_, keys)| keys.len());
    let key_lists = predicates
        .iter()
        .filter(|p| p.op == PredicateOp::In && is_key(&p.path))
        .filter_map(|p| Some((p, p.value.as_array()?)));
    for (p, listed) in key_lists {
        // Elements that are not strings name no key.
        let keys: BTreeSet<&str> = listed.iter().filter_map(Value::as_str).collect();
        if keys.len() <= fewer {
            return Named::Found(Candidates {
                keys: keys.into_iter().map(str::to_string).collect(),
                by: Some(lookup(PRIMARY, &p.path)),
            });
        }
    }
    let most = lookup_allowance(documents).min(fewer);
    if let Some(edges) = adjacency.and_then(|index| ends.at_any(index, most)) {
        return Named::Found(edges);
    }
    let unique = predicates
        .iter()
        .filter(|p| p.op == PredicateOp::In)
        .filter_map(|p| single_field_index_on(state, collection, &p.path))
        .filter(|def| def.unique);
    for def in unique {
        let entries = unique_entries(state, collection, def);
        let found = compared_values(def, predicates, true, most)
            .and_then(|values| value_keys(&values))
            .and_then(|keys| {
                held(
                    &keys,
                    |vk| entries.and_then(|map| map.get(vk)).into_iter(),
                    most,
                )
            });
        if let Some(keys) = found {
            return in_order((def, keys));
        }
    }
    let listed = covering(state, collection, predicates, true, most);
    match read(state, collection, &listed, most) {
        Ok(Some(listed)) => return in_order(listed),
        Ok(None) => {}
        Err(missing) => return Named::Build(missing),
    }
    if may_be_narrower(fewer) {
        match by_range(state, collection, predicates, most) {
            Ok(Some(range)) => return Named::Found(range),
            Ok(None) => {}
            Err(missing) => return Named::Build(missing),
        }
    }
    exact.map_or(Named::Scan, in_order)
}

impl NativeState {
    /// How many documents a collection holds; `None` when there is none.
    pub(super) fn document_count(&self, collection: &str) -> Option<usize> {
        self.keys
            .get(collection)
            .map(BTreeSet::len)
            .or_else(|| self.collections.get(collection).map(|docs| docs.len()))
    }
}

impl NativeBackend {
    /// The documents an index names for the filter, with the state in which
    /// it names them; `None` when no index answers it and the collection has
    /// to be scanned, as one that does not exist also is: the scan reports it.
    pub(super) fn indexed_candidates(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
    ) -> Result<(RwLockReadGuard<'_, NativeState>, Option<Candidates>)> {
        let ends = Ends::of(predicates);
        loop {
            let mut state = self.read_state()?;
            let mut adjacency = None;
            if state.collection_types.get(collection) == Some(&CollectionType::Edge)
                && ends.wanted(state.document_count(collection).map_or(0, lookup_allowance))
            {
                drop(state);
                let (current, mut indexes) = self.read_with_adjacency(&[collection])?;
                (state, adjacency) = (current, indexes.pop());
            }
            let missing = match named(&state, collection, predicates, &ends, adjacency.as_deref()) {
                Named::Found(found) => return Ok((state, Some(found))),
                Named::Scan => return Ok((state, None)),
                Named::Build(missing) => missing,
            };
            drop(state);
            self.build_lookups(collection, &missing)?;
        }
    }

    /// Build the entries that are `wanted` of indexes that still exist and
    /// have none, from the documents, under the write lock so no write is
    /// missed.
    pub(super) fn build_lookups(&self, collection: &str, wanted: &[Wanted]) -> Result<()> {
        let mut state = self.write_state()?;
        let declared = |def: &IndexDef| {
            let defs = state.indexes.get(collection);
            defs.is_some_and(|defs| defs.contains(def))
        };
        let mut equal: Vec<(&IndexDef, HashMap<String, BTreeSet<String>>)> = Vec::new();
        let mut ordered: Vec<(&IndexDef, Vec<(Values, String)>)> = Vec::new();
        for wanted in wanted {
            match wanted {
                Wanted::Equal(def) => {
                    if declared(def) && !lookup_built(&state, collection, &index_name(def)) {
                        equal.push((def, HashMap::new()));
                    }
                }
                Wanted::Order(def) => {
                    if declared(def) && state.ordered_entries(collection, def).is_none() {
                        ordered.push((def, Vec::new()));
                    }
                }
            }
        }
        if equal.is_empty() && ordered.is_empty() {
            return Ok(());
        }
        let defs = equal.iter().map(|(def, _)| *def);
        let form = Form::for_indexes(defs.chain(ordered.iter().map(|(def, _)| *def)));
        self.for_each_indexed_document(&state, collection, form, |key, doc| {
            for (def, map) in &mut equal {
                if let Some(vk) = value_key(def, doc) {
                    map.entry(vk).or_default().insert(key.to_string());
                }
            }
            for (def, entries) in &mut ordered {
                if let Some(values) = Values::of(def, doc) {
                    entries.push((values, key.to_string()));
                }
            }
            Ok(())
        })?;
        for (def, map) in equal {
            let built = state.lookups.entry(collection.to_string()).or_default();
            built.insert(index_name(def), map);
        }
        for (def, entries) in ordered {
            let built = state.ordered.entry(collection.to_string()).or_default();
            built.insert(index_name(def), Ordered::of(entries));
        }
        Ok(())
    }
}
