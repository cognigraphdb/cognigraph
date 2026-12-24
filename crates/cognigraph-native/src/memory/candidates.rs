//! Which documents a filter reads: those an index names for its `==` and
//! `IN` predicates, or all of them. The filter is applied to each document
//! read either way, so the choice changes the work and never the rows.
//!
//! An `==` always uses an index that can answer it. An `IN` list does when
//! its values and the documents they name come to no more than
//! [`lookup_allowance`] of the collection: past that one walk of the
//! collection is cheaper than as many single reads. A list of keys names
//! one document each and is always read by them.

use std::collections::{BTreeSet, HashMap};

use cognigraph_core::{
    CollectionType, FieldPredicate, IndexDef, IndexLookup, PredicateOp, Result, lookup_allowance,
};
use serde_json::Value;

use super::indexes::{index_name, reads_marker, value_key};
use super::lookup_keys::{
    MAX_LOOKUP_KEYS, compared_values, equal_value_keys, names_field, value_keys,
};
use super::{NativeBackend, NativeState};

/// The name reported for a lookup by `_key`.
const PRIMARY: &str = "primary";
/// The name reported for a lookup of edges by the vertex at one end.
const ADJACENCY: &str = "adjacency";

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
    /// Non-unique indexes that can answer and have no entries yet.
    Build(Vec<IndexDef>),
    Scan,
}

fn lookup(index: &str, path: &[String]) -> Option<IndexLookup> {
    Some(IndexLookup {
        index: index.to_string(),
        field: path.join("."),
    })
}

fn lookup_by(def: &IndexDef) -> Option<IndexLookup> {
    Some(IndexLookup {
        index: index_name(def),
        field: def.fields.join(", "),
    })
}

fn is_key(path: &[String]) -> bool {
    path.len() == 1 && path[0] == "_key"
}

/// Whether a path is an end of an edge, and if so whether edges leave it.
fn endpoint(path: &[String]) -> Option<bool> {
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
                    by: lookup(PRIMARY, &p.path),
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
                by: lookup_by(def),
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
) -> std::result::Result<Option<Holders<'a>>, Vec<IndexDef>> {
    let mut missing = Vec::new();
    for (def, values) in covering {
        let entries = state
            .lookups
            .get(collection)
            .and_then(|per_index| per_index.get(&index_name(def)));
        let Some(entries) = entries else {
            missing.push((*def).clone());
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
        by: lookup_by(def),
    })
}

/// What the entries of `state` say of a filter. `endpoints` are the edges a
/// list of vertices names, with what finding them counts for.
fn named(
    state: &NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
    endpoints: &mut Option<(usize, Candidates)>,
    allowance: usize,
) -> Named {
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
                by: lookup(PRIMARY, &p.path),
            });
        }
    }
    let most = allowance.min(fewer);
    if let Some((_, edges)) = endpoints.take_if(|(reads, _)| *reads <= most) {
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
        Ok(listed) => listed.or(exact).map_or(Named::Scan, in_order),
        Err(missing) => Named::Build(missing),
    }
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
    /// The documents an index names for the filter, `None` when none answers
    /// it and the collection has to be scanned, as one that does not exist
    /// also is: the scan reports it.
    pub(super) fn indexed_candidates(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
    ) -> Result<Option<Candidates>> {
        let (edges, allowance) = {
            let state = self.read_state()?;
            let (Some(kind), Some(documents)) = (
                state.collection_types.get(collection),
                state.document_count(collection),
            ) else {
                return Ok(None);
            };
            (*kind == CollectionType::Edge, lookup_allowance(documents))
        };
        // Nothing is in an empty list.
        let empty = predicates
            .iter()
            .find(|p| p.op == PredicateOp::In && p.value.as_array().is_some_and(Vec::is_empty));
        if let Some(p) = empty {
            let index = equality_index(&*self.read_state()?, collection, &p.path, None);
            return Ok(Some(Candidates {
                keys: Vec::new(),
                by: index.and_then(|index| lookup(&index, &p.path)),
            }));
        }
        let mut endpoints = None;
        if edges {
            if let Some(edges) = self.edges_at(collection, predicates)? {
                return Ok(Some(edges));
            }
            endpoints = self.edges_at_any(collection, predicates, allowance)?;
        }
        loop {
            let missing = {
                let state = self.read_state()?;
                match named(&state, collection, predicates, &mut endpoints, allowance) {
                    Named::Found(found) => return Ok(Some(found)),
                    Named::Scan => return Ok(None),
                    Named::Build(missing) => missing,
                }
            };
            self.build_lookups(collection, &missing)?;
        }
    }

    /// The edges at the one vertex an `==` on `_from` or `_to` names, from
    /// the index a traversal uses: on a collection of 17,600 edges a scan
    /// cost some 49 ms for each outer row and this some 3 ms.
    fn edges_at(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
    ) -> Result<Option<Candidates>> {
        let pinned = predicates
            .iter()
            .filter(|p| p.op == PredicateOp::Eq)
            .find_map(|p| Some((p, endpoint(&p.path)?, p.value.as_str()?)));
        let Some((p, outbound, vertex)) = pinned else {
            return Ok(None);
        };
        let index = self.adjacency_index(collection)?;
        Ok(Some(Candidates {
            keys: index
                .adjacent(vertex, outbound)
                .map(|edge| edge.key.to_string())
                .collect(),
            by: lookup(ADJACENCY, &p.path),
        }))
    }

    /// The edges at any of the vertices an `IN` list on `_from` or `_to`
    /// names, in key order, and how many vertices and edges that is; `None`
    /// when it is more than `most`. A list with anything but strings is left
    /// to the scan.
    fn edges_at_any(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        most: usize,
    ) -> Result<Option<(usize, Candidates)>> {
        let lists = predicates
            .iter()
            .filter(|p| p.op == PredicateOp::In)
            .filter_map(|p| {
                let vertices: Option<BTreeSet<&str>> =
                    p.value.as_array()?.iter().map(Value::as_str).collect();
                Some((p, endpoint(&p.path)?, vertices?))
            })
            .filter(|(_, _, vertices)| vertices.len() <= most);
        for (p, outbound, vertices) in lists {
            let index = self.adjacency_index(collection)?;
            let edges: usize = vertices
                .iter()
                .map(|vertex| index.degree(vertex, outbound))
                .sum();
            let reads = vertices.len() + edges;
            if reads > most {
                continue;
            }
            let mut keys: Vec<String> = vertices
                .iter()
                .flat_map(|vertex| index.adjacent(vertex, outbound))
                .map(|edge| edge.key.to_string())
                .collect();
            keys.sort_unstable();
            let by = lookup(ADJACENCY, &p.path);
            return Ok(Some((reads, Candidates { keys, by })));
        }
        Ok(None)
    }

    /// Build the entries of the indexes `wanted`, those that still exist and
    /// have none, from the documents, under the write lock so no write is
    /// missed.
    fn build_lookups(&self, collection: &str, wanted: &[IndexDef]) -> Result<()> {
        let mut state = self.write_state()?;
        let mut built: Vec<(&IndexDef, HashMap<String, BTreeSet<String>>)> = wanted
            .iter()
            .filter(|def| {
                state
                    .indexes
                    .get(collection)
                    .is_some_and(|defs| defs.contains(def))
                    && !lookup_built(&state, collection, &index_name(def))
            })
            .map(|def| (def, HashMap::new()))
            .collect();
        if built.is_empty() {
            return Ok(());
        }
        self.for_each_stored_document(&state, collection, |key, doc| {
            for (def, map) in &mut built {
                if let Some(vk) = value_key(def, doc) {
                    map.entry(vk).or_default().insert(key.to_string());
                }
            }
            Ok(())
        })?;
        let per_collection = state.lookups.entry(collection.to_string()).or_default();
        for (def, map) in built {
            per_collection.insert(index_name(def), map);
        }
        Ok(())
    }
}
