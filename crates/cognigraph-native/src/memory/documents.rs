//! Document CRUD bodies for the `GraphBackend` impl — synchronous inherent
//! methods; `backend.rs` delegates to them.

use cognigraph_core::{
    CogniGraphError, CollectionType, DocumentId, FieldPredicate, PredicateOp, Result,
};
use serde_json::Value;
use std::ops::Bound;
use tracing::debug;

use crate::storage::StoreOp;

use cognigraph_core::{PredicateSet, project_fields};

use super::helpers::{
    check_collection_type, check_shape, collection, collection_mut, document_key, merge_json,
    stamp_document,
};
use super::{NativeBackend, VectorMode, indexes};

impl NativeBackend {
    pub(super) fn create_document_impl(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        check_shape(CollectionType::Document, &doc)?;
        let key = document_key(&doc);
        let doc = stamp_document(collection, &key, doc);
        let mut state = self.write_state()?;
        check_collection_type(&state, collection, CollectionType::Document)?;
        if self.paged() {
            if state
                .keys
                .get(collection)
                .is_some_and(|keys| keys.contains(&key))
            {
                return Err(CogniGraphError::DocumentConflict(format!(
                    "{collection}/{key}"
                )));
            }
            let added = indexes::check(&state, &Default::default(), collection, &key, &doc)?;
            let mut ops = vec![
                StoreOp::PutCollection {
                    name: collection,
                    collection_type: *state
                        .collection_types
                        .get(collection)
                        .unwrap_or(&CollectionType::Document),
                },
                StoreOp::PutDocument {
                    collection,
                    key: &key,
                    doc: &doc,
                },
            ];
            ops.extend(indexes::ops(collection, &key, &indexes::NONE, &added));
            self.persist(&mut state, &ops)?;
            indexes::apply(&mut state, collection, &key, &indexes::NONE, &added);
            state
                .collection_types
                .entry(collection.to_string())
                .or_insert(CollectionType::Document);
            state
                .keys
                .entry(collection.to_string())
                .or_default()
                .insert(key.clone());
            self.cache_put(
                collection,
                &key,
                &self.strip_embedding_if_sidecar(doc.clone()),
            );
            return Ok(DocumentId::new(collection, key));
        }
        if state
            .collections
            .get(collection)
            .is_some_and(|docs| docs.contains_key(&key))
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "{collection}/{key}"
            )));
        }
        let recorded_type = *state
            .collection_types
            .get(collection)
            .unwrap_or(&CollectionType::Document);
        let added = indexes::check(&state, &Default::default(), collection, &key, &doc)?;
        let mut ops = vec![
            StoreOp::PutCollection {
                name: collection,
                collection_type: recorded_type,
            },
            StoreOp::PutDocument {
                collection,
                key: &key,
                doc: &doc,
            },
        ];
        ops.extend(indexes::ops(collection, &key, &indexes::NONE, &added));
        self.persist(&mut state, &ops)?;
        indexes::apply(&mut state, collection, &key, &indexes::NONE, &added);
        collection_mut(&mut state, collection, CollectionType::Document)
            .insert(key.clone(), self.strip_embedding_if_sidecar(doc.clone()));
        debug!(collection, key, "native document created");
        Ok(DocumentId::new(collection, key))
    }

    pub(super) fn get_document_impl(
        &self,
        collection_name: &str,
        key: &str,
    ) -> Result<Option<Value>> {
        if self.paged() {
            return self.fetch_paged(collection_name, key);
        }
        let state = self.read_state()?;
        Ok(state
            .collections
            .get(collection_name)
            .and_then(|collection| collection.get(key))
            .cloned())
    }

    pub(super) fn update_document_impl(
        &self,
        collection_name: &str,
        key: &str,
        update: Value,
    ) -> Result<Value> {
        let not_found = || CogniGraphError::DocumentNotFound {
            collection: collection_name.to_string(),
            key: key.to_string(),
        };
        if self.paged() {
            let mut state = self.write_state()?;
            let Some(keys) = state.keys.get(collection_name) else {
                return Err(CogniGraphError::CollectionNotFound(
                    collection_name.to_string(),
                ));
            };
            if !keys.contains(key) {
                return Err(not_found());
            }
            let mut updated = self
                .require_store()?
                .get_document_raw(collection_name, key)?
                .ok_or_else(not_found)?;
            let removed = indexes::entries_of(&state, collection_name, &updated);
            check_patch(&update)?;
            merge_json(&mut updated, update);
            let updated = stamp_document(collection_name, key, updated);
            check_shape(collection_type_of(&state, collection_name), &updated)?;
            let added =
                indexes::check(&state, &Default::default(), collection_name, key, &updated)?;
            let mut ops = vec![StoreOp::PutDocument {
                collection: collection_name,
                key,
                doc: &updated,
            }];
            ops.extend(indexes::ops(collection_name, key, &removed, &added));
            self.persist(&mut state, &ops)?;
            indexes::apply(&mut state, collection_name, key, &removed, &added);
            let stored = self.strip_embedding_if_sidecar(updated.clone());
            self.cache_put(collection_name, key, &stored);
            self.triples_invalidate(collection_name);
            drop(state);
            return Ok(stored);
        }
        let mut state = self.write_state()?;
        let collection = state
            .collections
            .get_mut(collection_name)
            .ok_or_else(|| CogniGraphError::CollectionNotFound(collection_name.to_string()))?;
        let mut updated = if self.vector_mode == VectorMode::Sidecar {
            // Merge against the redb truth so a partial update cannot
            // silently drop the (stripped) embedding.
            if !collection.contains_key(key) {
                return Err(not_found());
            }
            self.store
                .as_ref()
                .ok_or_else(|| {
                    CogniGraphError::BackendError("sidecar mode requires storage".into())
                })?
                .get_document_raw(collection_name, key)?
                .ok_or_else(not_found)?
        } else {
            collection.get(key).cloned().ok_or_else(not_found)?
        };
        let removed = indexes::entries_of(&state, collection_name, &updated);
        check_patch(&update)?;
        merge_json(&mut updated, update);
        let updated = stamp_document(collection_name, key, updated);
        check_shape(collection_type_of(&state, collection_name), &updated)?;
        let added = indexes::check(&state, &Default::default(), collection_name, key, &updated)?;
        let mut ops = vec![StoreOp::PutDocument {
            collection: collection_name,
            key,
            doc: &updated,
        }];
        ops.extend(indexes::ops(collection_name, key, &removed, &added));
        self.persist(&mut state, &ops)?;
        indexes::apply(&mut state, collection_name, key, &removed, &added);
        let stored = self.strip_embedding_if_sidecar(updated.clone());
        state
            .collections
            .get_mut(collection_name)
            .ok_or_else(|| CogniGraphError::CollectionNotFound(collection_name.to_string()))?
            .insert(key.to_string(), stored.clone());
        self.triples_invalidate(collection_name);
        Ok(stored)
    }

    pub(super) fn replace_document_impl(
        &self,
        collection_name: &str,
        key: &str,
        doc: Value,
    ) -> Result<Value> {
        if self.paged() {
            let mut state = self.write_state()?;
            let Some(keys) = state.keys.get(collection_name) else {
                return Err(CogniGraphError::CollectionNotFound(
                    collection_name.to_string(),
                ));
            };
            if !keys.contains(key) {
                return Err(CogniGraphError::DocumentNotFound {
                    collection: collection_name.to_string(),
                    key: key.to_string(),
                });
            }
            let previous = self.stored_document(&state, collection_name, key)?;
            let removed = previous
                .as_ref()
                .map(|old| indexes::entries_of(&state, collection_name, old))
                .unwrap_or_default();
            check_shape(collection_type_of(&state, collection_name), &doc)?;
            let doc = stamp_document(collection_name, key, doc);
            let added = indexes::check(&state, &Default::default(), collection_name, key, &doc)?;
            let mut ops = vec![StoreOp::PutDocument {
                collection: collection_name,
                key,
                doc: &doc,
            }];
            ops.extend(indexes::ops(collection_name, key, &removed, &added));
            self.persist(&mut state, &ops)?;
            indexes::apply(&mut state, collection_name, key, &removed, &added);
            let stored = self.strip_embedding_if_sidecar(doc);
            self.cache_put(collection_name, key, &stored);
            self.triples_invalidate(collection_name);
            drop(state);
            return Ok(stored);
        }
        let mut state = self.write_state()?;
        if !state
            .collections
            .get(collection_name)
            .ok_or_else(|| CogniGraphError::CollectionNotFound(collection_name.to_string()))?
            .contains_key(key)
        {
            return Err(CogniGraphError::DocumentNotFound {
                collection: collection_name.to_string(),
                key: key.to_string(),
            });
        }
        let previous = self.stored_document(&state, collection_name, key)?;
        let removed = previous
            .as_ref()
            .map(|old| indexes::entries_of(&state, collection_name, old))
            .unwrap_or_default();
        check_shape(collection_type_of(&state, collection_name), &doc)?;
        let doc = stamp_document(collection_name, key, doc);
        let added = indexes::check(&state, &Default::default(), collection_name, key, &doc)?;
        let mut ops = vec![StoreOp::PutDocument {
            collection: collection_name,
            key,
            doc: &doc,
        }];
        ops.extend(indexes::ops(collection_name, key, &removed, &added));
        self.persist(&mut state, &ops)?;
        indexes::apply(&mut state, collection_name, key, &removed, &added);
        let stored = self.strip_embedding_if_sidecar(doc);
        state
            .collections
            .get_mut(collection_name)
            .ok_or_else(|| CogniGraphError::CollectionNotFound(collection_name.to_string()))?
            .insert(key.to_string(), stored.clone());
        self.triples_invalidate(collection_name);
        Ok(stored)
    }

    pub(super) fn delete_document_impl(&self, collection_name: &str, key: &str) -> Result<bool> {
        if self.paged() {
            let mut state = self.write_state()?;
            let Some(keys) = state.keys.get_mut(collection_name) else {
                return Ok(false);
            };
            if !keys.contains(key) {
                return Ok(false);
            }
            let previous = self.stored_document(&state, collection_name, key)?;
            let removed = previous
                .as_ref()
                .map(|old| indexes::entries_of(&state, collection_name, old))
                .unwrap_or_default();
            let mut ops = vec![StoreOp::DeleteDocument {
                collection: collection_name,
                key,
            }];
            ops.extend(indexes::ops(collection_name, key, &removed, &indexes::NONE));
            self.persist(&mut state, &ops)?;
            indexes::apply(&mut state, collection_name, key, &removed, &indexes::NONE);
            state
                .keys
                .get_mut(collection_name)
                .ok_or_else(|| CogniGraphError::CollectionNotFound(collection_name.to_string()))?
                .remove(key);
            self.cache_remove(collection_name, key);
            self.triples_invalidate(collection_name);
            drop(state);
            return Ok(true);
        }
        let mut state = self.write_state()?;
        let Some(collection) = state.collections.get_mut(collection_name) else {
            return Ok(false);
        };
        if !collection.contains_key(key) {
            return Ok(false);
        }
        let previous = self.stored_document(&state, collection_name, key)?;
        let freed = previous
            .as_ref()
            .map(|old| indexes::entries_of(&state, collection_name, old))
            .unwrap_or_default();
        let mut ops = vec![StoreOp::DeleteDocument {
            collection: collection_name,
            key,
        }];
        ops.extend(indexes::ops(collection_name, key, &freed, &indexes::NONE));
        self.persist(&mut state, &ops)?;
        indexes::apply(&mut state, collection_name, key, &freed, &indexes::NONE);
        let removed = state
            .collections
            .get_mut(collection_name)
            .is_some_and(|docs| docs.remove(key).is_some());
        self.triples_invalidate(collection_name);
        Ok(removed)
    }

    pub(super) fn list_documents_impl(
        &self,
        collection_name: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        if self.paged() {
            let state = self.read_state()?;
            if !state.keys.contains_key(collection_name) {
                return Err(CogniGraphError::CollectionNotFound(
                    collection_name.to_string(),
                ));
            }
            drop(state);
            return Ok(self
                .require_store()?
                .scan_collection_page(collection_name, limit, offset)?
                .into_iter()
                .map(|doc| self.strip_embedding_if_sidecar(doc))
                .collect());
        }
        let state = self.read_state()?;
        let collection = collection(&state, collection_name)?;
        Ok(collection
            .values()
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    pub(super) fn list_documents_projected_impl(
        &self,
        collection_name: &str,
        fields: &[String],
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        if self.paged() {
            let state = self.read_state()?;
            if !state.keys.contains_key(collection_name) {
                return Err(CogniGraphError::CollectionNotFound(
                    collection_name.to_string(),
                ));
            }
            drop(state);
            return Ok(self
                .require_store()?
                .scan_collection_page(collection_name, limit, offset)?
                .into_iter()
                .map(|doc| project_fields(&self.strip_embedding_if_sidecar(doc), fields))
                .collect());
        }
        let state = self.read_state()?;
        let collection = collection(&state, collection_name)?;
        Ok(collection
            .values()
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .map(|doc| project_fields(doc, fields))
            .collect())
    }

    /// Whether `collection` holds a document with `key`, answered from the
    /// key set without reading or parsing the document. An unknown collection
    /// holds nothing.
    pub fn contains_document(&self, collection: &str, key: &str) -> Result<bool> {
        let state = self.read_state()?;
        Ok(if self.paged() {
            state
                .keys
                .get(collection)
                .is_some_and(|keys| keys.contains(key))
        } else {
            state
                .collections
                .get(collection)
                .is_some_and(|documents| documents.contains_key(key))
        })
    }

    pub(super) fn list_documents_after_key_impl(
        &self,
        collection_name: &str,
        after_key: Option<&str>,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<Value>> {
        if self.paged() {
            let state = self.read_state()?;
            if !state.keys.contains_key(collection_name) {
                return Err(CogniGraphError::CollectionNotFound(
                    collection_name.to_string(),
                ));
            }
            drop(state);
            return Ok(self
                .require_store()?
                .scan_collection_after_key(collection_name, after_key, limit)?
                .into_iter()
                .map(|doc| project_fields(&self.strip_embedding_if_sidecar(doc), fields))
                .collect());
        }

        let state = self.read_state()?;
        let collection = collection(&state, collection_name)?;
        let lower = after_key.map_or(Bound::Unbounded, Bound::Excluded);
        Ok(collection
            .range::<str, _>((lower, Bound::Unbounded))
            .take(limit)
            .map(|(_, doc)| project_fields(doc, fields))
            .collect())
    }

    /// Filtered scan: predicates run BY REFERENCE before any clone, so a
    /// selective filter never materializes the losers (or their embedding
    /// arrays). Paging applies after filtering, per the trait contract.
    /// Edge keys to consider when a predicate pins `_from`/`_to` to one vertex,
    /// or None when no such predicate applies (caller falls back to the scan).
    ///
    /// Deliberately narrow: only `Eq` against a string on an EDGE collection.
    /// Anything else — a range, a non-edge collection, a non-string value —
    /// keeps the previous behaviour, so this can only make queries faster, never
    /// change which rows they return.
    fn adjacency_candidates(
        &self,
        collection_name: &str,
        predicates: &[FieldPredicate],
    ) -> Result<Option<Vec<String>>> {
        let pinned = predicates.iter().find_map(|p| {
            if p.op != PredicateOp::Eq || p.path.len() != 1 {
                return None;
            }
            let vertex = p.value.as_str()?;
            match p.path[0].as_str() {
                "_from" => Some((true, vertex.to_string())),
                "_to" => Some((false, vertex.to_string())),
                _ => None,
            }
        });
        let Some((outbound, vertex)) = pinned else {
            return Ok(None);
        };
        {
            let state = self.read_state()?;
            let Some(kind) = state.collection_types.get(collection_name) else {
                return Ok(None);
            };
            if *kind != CollectionType::Edge {
                return Ok(None);
            }
        }
        let index = self.edge_adjacency(collection_name)?;
        let side = if outbound { &index.from } else { &index.to };
        Ok(Some(side.get(&vertex).cloned().unwrap_or_default()))
    }

    pub(super) fn list_documents_filtered_impl(
        &self,
        collection_name: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let select = |doc: &Value| -> Value {
            match fields {
                Some(fields) => project_fields(doc, fields),
                None => doc.clone(),
            }
        };
        // An equality on `_from`/`_to` is an adjacency lookup, not a scan. The
        // index already existed for traversal; using it here is what makes a
        // correlated `FILTER e._to == <vertex>` affordable — on a 17.6k-edge
        // collection the scan cost ~49 ms per outer row against ~3 ms for the
        // indexed lookup.
        // An equality on `_key`, on a single-field unique index or on every
        // field of a non-unique index reads the holders the index names, the
        // same way.
        let candidates = match self.adjacency_candidates(collection_name, predicates)? {
            Some(candidates) => Some(candidates),
            None => {
                let found = {
                    let state = self.read_state()?;
                    super::indexes::equality_candidates(&state, collection_name, predicates)
                };
                match found {
                    Some(candidates) => Some(candidates),
                    // A non-unique index that can answer is built on first use.
                    None if self.build_lookups(collection_name, predicates)? => {
                        let state = self.read_state()?;
                        super::indexes::equality_candidates(&state, collection_name, predicates)
                    }
                    None => None,
                }
            }
        };
        let prepared = PredicateSet::new(predicates);
        if let Some(candidates) = candidates {
            let mut rows = Vec::new();
            let mut skipped = 0usize;
            let offset = offset.unwrap_or(0);
            let limit = limit.unwrap_or(usize::MAX);
            for key in candidates {
                let Some(doc) = self.get_document_impl(collection_name, &key)? else {
                    continue;
                };
                // An index narrows by one predicate only; every predicate is
                // still applied, so results are identical to the scan path.
                if !prepared.matches(&doc) {
                    continue;
                }
                if skipped < offset {
                    skipped += 1;
                    continue;
                }
                rows.push(select(&doc));
                if rows.len() >= limit {
                    break;
                }
            }
            return Ok(rows);
        }
        #[cfg(test)]
        self.filtered_scans
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.paged() {
            let state = self.read_state()?;
            if !state.keys.contains_key(collection_name) {
                return Err(CogniGraphError::CollectionNotFound(
                    collection_name.to_string(),
                ));
            }
            drop(state);
            return Ok(self
                .require_store()?
                .scan_collection_filtered(collection_name, predicates, limit, offset, |doc| {
                    self.strip_embedding_if_sidecar(doc)
                })?
                .into_iter()
                .map(|doc| match fields {
                    Some(fields) => project_fields(&doc, fields),
                    None => doc,
                })
                .collect());
        }
        let state = self.read_state()?;
        let collection = collection(&state, collection_name)?;
        Ok(collection
            .values()
            .filter(|doc| prepared.matches(doc))
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .map(select)
            .collect())
    }
}

/// The recorded type of an existing collection (document when unrecorded).
fn collection_type_of(state: &super::NativeState, collection: &str) -> CollectionType {
    state
        .collection_types
        .get(collection)
        .copied()
        .unwrap_or(CollectionType::Document)
}

/// An update merges an object into the stored document; anything else was
/// silently ignored before.
pub(super) fn check_patch(update: &Value) -> Result<()> {
    if update.is_object() {
        Ok(())
    } else {
        Err(CogniGraphError::ValidationError(
            "an update must be a JSON object".into(),
        ))
    }
}
