//! Atomic batch execution for the `GraphBackend` impl — synchronous inherent
//! method; `backend.rs` delegates to it.

use cognigraph_core::{BatchOp, CogniGraphError, CollectionType, Result};
use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use crate::storage::StoreOp;

use super::draft::Draft;
use super::helpers::{
    check_shape, collection_mut, document_key, stamp_document, stamp_edge, type_mismatch,
};
use super::{NativeBackend, NativeState, indexes};

impl NativeBackend {
    pub(super) fn require_keys(
        &self,
        state: &NativeState,
        collection: &str,
        keys: &[String],
    ) -> Result<()> {
        for key in keys {
            if !self.contains_in(state, collection, key) {
                return Err(CogniGraphError::DocumentNotFound {
                    collection: collection.to_owned(),
                    key: key.clone(),
                });
            }
        }
        Ok(())
    }

    /// Atomic batch: everything validated and prepared under the write
    /// lock, persisted in ONE redb transaction, and only then applied to
    /// memory/cache/sidecar — all-or-nothing by construction.
    pub(super) fn execute_batch_impl(
        &self,
        ops: Vec<BatchOp>,
        watch: Option<&cognigraph_core::UpdateWatch>,
    ) -> Result<Vec<Value>> {
        enum Effect {
            Put(Draft),
            Delete,
        }
        let mut state = self.write_state()?;

        // Validate once against the pre-batch state. Repeated keys still
        // merge in order. The writer lock stays held through commit.
        if let Some(watch) = watch {
            self.require_keys(&state, watch.collection(), watch.keys())?;
            self.update_watches.check(watch)?;
        }

        // Phase 1: validate every op and compute its final document. Unique
        // index deltas are computed in order against a batch shadow so an
        // earlier op's freed value is usable by a later one.
        let mut planned: Vec<(String, String, CollectionType, Effect)> = Vec::new();
        // The latest planned operation on each key, so a later operation
        // finds an earlier one's effect without scanning `planned`.
        let mut latest: HashMap<String, HashMap<String, usize>> = HashMap::new();
        let mut deltas: Vec<(indexes::Entries, indexes::Entries)> = Vec::new();
        let mut shadow: indexes::Shadow = Default::default();
        // The collections that the batch creates.
        let mut created: BTreeMap<String, CollectionType> = BTreeMap::new();
        let mut collection_type = |collection: &str, new: CollectionType| -> CollectionType {
            if let Some(known) = state.collection_types.get(collection) {
                return *known;
            }
            *created.entry(collection.to_owned()).or_insert(new)
        };
        // What is new gets the fields that every document or every edge has;
        // what was there keeps its own and gets the time of the change, as
        // after a single write.
        let stamp_new = |collection: &str,
                         key: &str,
                         collection_type: CollectionType,
                         value: Value|
         -> Result<Value> {
            check_shape(collection_type, &value)?;
            if collection_type == CollectionType::Edge {
                Ok(stamp_edge(collection, key, value))
            } else {
                Ok(stamp_document(collection, key, value))
            }
        };
        let stamp_changed = |collection: &str,
                             key: &str,
                             collection_type: CollectionType,
                             draft: Draft|
         -> Result<Draft> {
            check_shape(collection_type, &draft.doc)?;
            Ok(draft.stamped(collection, key))
        };
        let earlier = |latest: &HashMap<String, HashMap<String, usize>>,
                       collection: &str,
                       key: &str|
         -> Option<usize> { latest.get(collection)?.get(key).copied() };
        let key_exists = |state: &NativeState,
                          planned: &[(String, String, CollectionType, Effect)],
                          latest: &HashMap<String, HashMap<String, usize>>,
                          collection: &str,
                          key: &str|
         -> bool {
            // Later ops see earlier ops' effects within the batch.
            if let Some(index) = earlier(latest, collection, key) {
                return matches!(planned[index].3, Effect::Put(_));
            }
            self.contains_in(state, collection, key)
        };
        let base = |state: &NativeState,
                    planned: &[(String, String, CollectionType, Effect)],
                    latest: &HashMap<String, HashMap<String, usize>>,
                    collection: &str,
                    key: &str|
         -> Result<Option<Draft>> {
            if let Some(index) = earlier(latest, collection, key) {
                return Ok(match &planned[index].3 {
                    Effect::Put(draft) => Some(draft.clone()),
                    Effect::Delete => None,
                });
            }
            self.draft_of(state, collection, key)
        };

        for op in &ops {
            let index = planned.len();
            match op {
                BatchOp::Insert { collection, doc } => {
                    let collection_type = collection_type(collection, CollectionType::Document);
                    let key = document_key(doc);
                    if key_exists(&state, &planned, &latest, collection, &key) {
                        return Err(CogniGraphError::DocumentConflict(format!(
                            "{collection}/{key}"
                        )));
                    }
                    let doc = stamp_new(collection, &key, collection_type, doc.clone())?;
                    let added = indexes::check(&state, &shadow, collection, &key, &doc)?;
                    indexes::shadow_write(
                        &mut shadow,
                        &state,
                        collection,
                        &key,
                        &indexes::NONE,
                        &added,
                    );
                    deltas.push((Vec::new(), added));
                    let put = Effect::Put(Draft::given(doc));
                    planned.push((collection.clone(), key, collection_type, put));
                }
                BatchOp::Update {
                    collection,
                    key,
                    merge,
                } => {
                    // Only an object merges; anything else refuses the batch
                    // before an operation is planned, as a direct update does.
                    super::documents::check_patch(merge)?;
                    let collection_type = collection_type(collection, CollectionType::Document);
                    if !key_exists(&state, &planned, &latest, collection, key) {
                        return Err(CogniGraphError::DocumentNotFound {
                            collection: collection.clone(),
                            key: key.clone(),
                        });
                    }
                    let current =
                        base(&state, &planned, &latest, collection, key)?.ok_or_else(|| {
                            CogniGraphError::DocumentNotFound {
                                collection: collection.clone(),
                                key: key.clone(),
                            }
                        })?;
                    let removed = indexes::entries_of(&state, collection, &current.doc);
                    let updated = current.merged(merge.clone());
                    let draft = stamp_changed(collection, key, collection_type, updated)?;
                    let added = indexes::check(&state, &shadow, collection, key, &draft.doc)?;
                    indexes::shadow_write(&mut shadow, &state, collection, key, &removed, &added);
                    deltas.push((removed, added));
                    planned.push((
                        collection.clone(),
                        key.clone(),
                        collection_type,
                        Effect::Put(draft),
                    ));
                }
                BatchOp::Replace {
                    collection,
                    key,
                    doc,
                } => {
                    let collection_type = collection_type(collection, CollectionType::Document);
                    if !key_exists(&state, &planned, &latest, collection, key) {
                        return Err(CogniGraphError::DocumentNotFound {
                            collection: collection.clone(),
                            key: key.clone(),
                        });
                    }
                    let previous = base(&state, &planned, &latest, collection, key)?;
                    let removed = previous
                        .as_ref()
                        .map(|old| indexes::entries_of(&state, collection, &old.doc))
                        .unwrap_or_default();
                    let replaced = Draft::over(previous.as_ref(), doc.clone());
                    let draft = stamp_changed(collection, key, collection_type, replaced)?;
                    let added = indexes::check(&state, &shadow, collection, key, &draft.doc)?;
                    indexes::shadow_write(&mut shadow, &state, collection, key, &removed, &added);
                    deltas.push((removed, added));
                    planned.push((
                        collection.clone(),
                        key.clone(),
                        collection_type,
                        Effect::Put(draft),
                    ));
                }
                BatchOp::Upsert { collection, doc } => {
                    // Insert or merge, judged against the store and the
                    // earlier operations of this batch under the same lock.
                    let collection_type = collection_type(collection, CollectionType::Document);
                    let key = document_key(doc);
                    let existing = if key_exists(&state, &planned, &latest, collection, &key) {
                        base(&state, &planned, &latest, collection, &key)?
                    } else {
                        None
                    };
                    let (removed, draft) = match existing {
                        Some(current) => {
                            let removed = indexes::entries_of(&state, collection, &current.doc);
                            let merged = current.merged(doc.clone());
                            let draft = stamp_changed(collection, &key, collection_type, merged)?;
                            (removed, draft)
                        }
                        None => {
                            let doc = stamp_new(collection, &key, collection_type, doc.clone())?;
                            (Vec::new(), Draft::given(doc))
                        }
                    };
                    let added = indexes::check(&state, &shadow, collection, &key, &draft.doc)?;
                    indexes::shadow_write(&mut shadow, &state, collection, &key, &removed, &added);
                    deltas.push((removed, added));
                    planned.push((collection.clone(), key, collection_type, Effect::Put(draft)));
                }
                BatchOp::PutEdge { collection, doc } => {
                    let edge = CollectionType::Edge;
                    let collection_type = collection_type(collection, edge);
                    if collection_type != edge {
                        return Err(CogniGraphError::ValidationError(type_mismatch(
                            collection,
                            collection_type,
                            edge,
                        )));
                    }
                    let key = document_key(doc);
                    let doc = stamp_new(collection, &key, edge, doc.clone())?;
                    let removed = base(&state, &planned, &latest, collection, &key)?
                        .map(|old| indexes::entries_of(&state, collection, &old.doc))
                        .unwrap_or_default();
                    let added = indexes::check(&state, &shadow, collection, &key, &doc)?;
                    indexes::shadow_write(&mut shadow, &state, collection, &key, &removed, &added);
                    deltas.push((removed, added));
                    let put = Effect::Put(Draft::given(doc));
                    planned.push((collection.clone(), key, edge, put));
                }
                BatchOp::Delete { collection, key } => {
                    let collection_type = collection_type(collection, CollectionType::Document);
                    if !key_exists(&state, &planned, &latest, collection, key) {
                        return Err(CogniGraphError::DocumentNotFound {
                            collection: collection.clone(),
                            key: key.clone(),
                        });
                    }
                    let removed = base(&state, &planned, &latest, collection, key)?
                        .map(|old| indexes::entries_of(&state, collection, &old.doc))
                        .unwrap_or_default();
                    indexes::shadow_write(
                        &mut shadow,
                        &state,
                        collection,
                        key,
                        &removed,
                        &indexes::NONE,
                    );
                    deltas.push((removed, Vec::new()));
                    planned.push((
                        collection.clone(),
                        key.clone(),
                        collection_type,
                        Effect::Delete,
                    ));
                }
            }
            let (collection, key, _, _) = &planned[index];
            latest
                .entry(collection.clone())
                .or_default()
                .insert(key.clone(), index);
        }

        // Phase 2: one committed transaction for the whole batch.
        let mut store_ops: Vec<StoreOp<'_>> = created
            .iter()
            .map(|(collection, collection_type)| StoreOp::PutCollection {
                name: collection,
                collection_type: *collection_type,
            })
            .collect();
        store_ops.extend(
            planned
                .iter()
                .map(|(collection, key, _, effect)| match effect {
                    Effect::Put(draft) => draft.put(collection, key),
                    Effect::Delete => StoreOp::DeleteDocument { collection, key },
                }),
        );
        for ((collection, key, _, _), (removed, added)) in planned.iter().zip(&deltas) {
            store_ops.extend(indexes::ops(collection, key, removed, added));
        }
        self.persist(&mut state, &store_ops)?;
        // Memory records the type the store just recorded, in every mode:
        // paged mode keeps no collection maps that would record it later.
        for (collection, collection_type) in &created {
            state
                .collection_types
                .entry(collection.clone())
                .or_insert(*collection_type);
        }

        // Phase 3: apply to memory, cache, and sidecar delta.
        let mut results = Vec::with_capacity(planned.len());
        for ((collection_name, key, collection_type, effect), (removed, added)) in
            planned.iter().zip(&deltas)
        {
            self.triples_invalidate(collection_name);
            indexes::apply(&mut state, collection_name, key, removed, added);
            match effect {
                Effect::Put(draft) => {
                    let stored = if self.paged() {
                        let stored = draft.clone().into_read();
                        state
                            .keys
                            .entry(collection_name.clone())
                            .or_default()
                            .insert(key.clone());
                        self.cache_put(collection_name, key, &stored);
                        stored
                    } else {
                        collection_mut(&mut state, collection_name, *collection_type);
                        state
                            .put_draft(collection_name, key, draft.clone(), self.keeps_vectors())
                            .clone()
                    };
                    results.push(stored);
                }
                Effect::Delete => {
                    if self.paged() {
                        if let Some(keys) = state.keys.get_mut(collection_name) {
                            keys.remove(key);
                        }
                        self.cache_remove(collection_name, key);
                    } else {
                        state.remove_resident(collection_name, key);
                    }
                    results.push(Value::Null);
                }
            }
        }
        Ok(results)
    }
}
