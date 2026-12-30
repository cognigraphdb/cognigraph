//! Edge write/read bodies for the `GraphBackend` impl — synchronous inherent
//! methods; `backend.rs` delegates to them.

use std::collections::BTreeSet;
use std::ops::Bound;

use cognigraph_core::{CogniGraphError, CollectionType, Direction, DocumentId, EdgePage, Result};
use serde_json::{Value, json};
use tracing::debug;
use uuid::Uuid;

use crate::storage::StoreOp;
use crate::storage_rows::VectorWrite;

use super::adjacency::AdjacencyIndex;
use super::indexed_read::Row;
use super::indexes::{self, Entries};
use super::{NativeBackend, NativeState};

use super::helpers::{check_collection_type, check_shape, collection_mut, edge_key, stamp_edge};

impl NativeBackend {
    pub(super) fn create_edge_impl(
        &self,
        collection_name: &str,
        edge: Value,
    ) -> Result<DocumentId> {
        check_shape(CollectionType::Edge, &edge)?;
        let from = edge
            .get("_from")
            .and_then(Value::as_str)
            .ok_or_else(|| CogniGraphError::ValidationError("Edge missing _from".into()))?
            .to_string();
        let to = edge
            .get("_to")
            .and_then(Value::as_str)
            .ok_or_else(|| CogniGraphError::ValidationError("Edge missing _to".into()))?
            .to_string();
        let key = edge_key(&edge);
        let edge = stamp_edge(collection_name, &key, edge);
        let mut state = self.write_state()?;
        check_collection_type(&state, collection_name, CollectionType::Edge)?;
        let added = indexes::entries_of(&state, collection_name, &edge);
        if self.paged() {
            if state
                .keys
                .get(collection_name)
                .is_some_and(|keys| keys.contains(&key))
            {
                return Err(CogniGraphError::DocumentConflict(format!(
                    "{collection_name}/{key}"
                )));
            }
            self.persist(
                &mut state,
                &[
                    StoreOp::PutCollection {
                        name: collection_name,
                        collection_type: CollectionType::Edge,
                    },
                    StoreOp::PutDocument {
                        collection: collection_name,
                        key: &key,
                        doc: &edge,
                        vector: VectorWrite::Given,
                    },
                ],
            )?;
            state
                .collection_types
                .entry(collection_name.to_string())
                .or_insert(CollectionType::Edge);
            state
                .keys
                .entry(collection_name.to_string())
                .or_default()
                .insert(key.clone());
            indexes::apply(&mut state, collection_name, &key, &indexes::NONE, &added);
            self.cache_put(collection_name, &key, &self.without_vector(edge));
            self.triples_invalidate(collection_name);
            return Ok(DocumentId::new(collection_name, key));
        }
        if state
            .collections
            .get(collection_name)
            .is_some_and(|edges| edges.contains_key(&key))
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "{collection_name}/{key}"
            )));
        }
        self.persist(
            &mut state,
            &[
                StoreOp::PutCollection {
                    name: collection_name,
                    collection_type: CollectionType::Edge,
                },
                StoreOp::PutDocument {
                    collection: collection_name,
                    key: &key,
                    doc: &edge,
                    vector: VectorWrite::Given,
                },
            ],
        )?;
        collection_mut(&mut state, collection_name, CollectionType::Edge);
        state.put_resident(collection_name, &key, edge, self.keeps_vectors());
        indexes::apply(&mut state, collection_name, &key, &indexes::NONE, &added);
        self.triples_invalidate(collection_name);
        debug!(
            collection = collection_name,
            key, from, to, "native edge created"
        );
        Ok(DocumentId::new(collection_name, key))
    }

    pub(super) fn upsert_edge_impl(
        &self,
        collection_name: &str,
        from: &str,
        to: &str,
        relation_type: &str,
        mut data: Value,
    ) -> Result<Value> {
        // The endpoints and relation are set below; the rest must be an object.
        if !data.is_object() {
            return Err(CogniGraphError::ValidationError(
                "edge data must be a JSON object".into(),
            ));
        }
        let mut state = self.write_state()?;
        check_collection_type(&state, collection_name, CollectionType::Edge)?;
        let existing_key = self.triple_key(&state, collection_name, from, to, relation_type)?;
        if self.paged() {
            if let Value::Object(obj) = &mut data {
                obj.insert("_from".into(), json!(from));
                obj.insert("_to".into(), json!(to));
                obj.insert("relation_type".into(), json!(relation_type));
            }
            let key = existing_key.unwrap_or_else(|| Uuid::new_v4().to_string());
            let edge = stamp_edge(collection_name, &key, data);
            let (removed, added) = self.edge_index_delta(&state, collection_name, &key, &edge)?;
            self.persist(
                &mut state,
                &[
                    StoreOp::PutCollection {
                        name: collection_name,
                        collection_type: CollectionType::Edge,
                    },
                    StoreOp::PutDocument {
                        collection: collection_name,
                        key: &key,
                        doc: &edge,
                        vector: VectorWrite::Given,
                    },
                ],
            )?;
            state
                .collection_types
                .entry(collection_name.to_string())
                .or_insert(CollectionType::Edge);
            state
                .keys
                .entry(collection_name.to_string())
                .or_default()
                .insert(key.clone());
            indexes::apply(&mut state, collection_name, &key, &removed, &added);
            let stored = self.without_vector(edge);
            self.cache_put(collection_name, &key, &stored);
            self.triple_record(collection_name, from, to, relation_type, &key);
            return Ok(stored);
        }
        if let Value::Object(obj) = &mut data {
            obj.insert("_from".into(), json!(from));
            obj.insert("_to".into(), json!(to));
            obj.insert("relation_type".into(), json!(relation_type));
        }
        let key = existing_key.unwrap_or_else(|| Uuid::new_v4().to_string());
        let edge = stamp_edge(collection_name, &key, data);
        let (removed, added) = self.edge_index_delta(&state, collection_name, &key, &edge)?;
        self.persist(
            &mut state,
            &[
                StoreOp::PutCollection {
                    name: collection_name,
                    collection_type: CollectionType::Edge,
                },
                StoreOp::PutDocument {
                    collection: collection_name,
                    key: &key,
                    doc: &edge,
                    vector: VectorWrite::Given,
                },
            ],
        )?;
        collection_mut(&mut state, collection_name, CollectionType::Edge);
        let stored = state
            .put_resident(collection_name, &key, edge, self.keeps_vectors())
            .clone();
        indexes::apply(&mut state, collection_name, &key, &removed, &added);
        self.triple_record(collection_name, from, to, relation_type, &key);
        Ok(stored)
    }

    /// The built index entries an upsert removes and adds. Edge collections
    /// carry no unique entries, so the stored edge is read only when one of
    /// the collection's non-unique indexes is built.
    fn edge_index_delta(
        &self,
        state: &NativeState,
        collection_name: &str,
        key: &str,
        edge: &Value,
    ) -> Result<(Entries, Entries)> {
        let added = indexes::entries_of(state, collection_name, edge);
        if !indexes::any_built(state, collection_name) {
            return Ok((Vec::new(), added));
        }
        let removed = self
            .draft_of(state, collection_name, key)?
            .map(|old| indexes::entries_of(state, collection_name, &old.doc))
            .unwrap_or_default();
        Ok((removed, added))
    }

    /// Edges touching `vertex_id`, in key order, answered from the adjacency
    /// index so the cost follows the vertex's degree, not the collection's
    /// size.
    pub(super) fn get_edges_impl(
        &self,
        collection_name: &str,
        vertex_id: &str,
        direction: Direction,
    ) -> Result<Vec<Value>> {
        self.edges_after(collection_name, vertex_id, direction, None, usize::MAX)
    }

    /// One page of [`Self::get_edges_impl`]: only the page's edges, plus one to
    /// learn whether more remain, are read.
    pub(super) fn get_edges_page_impl(
        &self,
        collection_name: &str,
        vertex_id: &str,
        direction: Direction,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<EdgePage> {
        let most = limit.saturating_add(1);
        let edges = self.edges_after(collection_name, vertex_id, direction, after_key, most)?;
        Ok(EdgePage::take(edges, limit))
    }

    /// The keys of the edges from one vertex to another in one relation, in
    /// key order. It looks through the shorter one of the lists of the two and
    /// reads only the edges that join them.
    pub(super) fn edge_keys_impl(
        &self,
        collection_name: &str,
        from: &str,
        to: &str,
        relation_type: &str,
    ) -> Result<Vec<String>> {
        let (state, indexes) = self.read_with_adjacency(&[collection_name])?;
        let (leaving, arriving) = (indexes[0].degree(from, true), indexes[0].degree(to, false));
        let (vertex, other, outbound) = if leaving <= arriving {
            (from, to, true)
        } else {
            (to, from, false)
        };
        let rows = self.rows_of(state)?;
        let mut keys = Vec::new();
        for edge in indexes[0].adjacent(vertex, outbound) {
            if edge.vertex.as_deref() != Some(other) {
                continue;
            }
            let row = rows.get(collection_name, &edge.key)?;
            let relation = row.as_ref().and_then(|row| row.get("relation_type"));
            if row.is_some()
                && relation.and_then(Value::as_str).unwrap_or_default() == relation_type
            {
                keys.push(edge.key.to_string());
            }
        }
        Ok(keys)
    }

    /// The first `most` edges of a vertex after a key.
    fn edges_after(
        &self,
        collection_name: &str,
        vertex_id: &str,
        direction: Direction,
        after_key: Option<&str>,
        most: usize,
    ) -> Result<Vec<Value>> {
        let (state, indexes) = self.read_with_adjacency(&[collection_name])?;
        let keys = adjacency_keys(&indexes[0], vertex_id, direction);
        let lower = after_key.map_or(Bound::Unbounded, Bound::Excluded);
        let rows = self.rows_of(state)?;
        let mut edges = Vec::new();
        for key in keys.range::<str, _>((lower, Bound::Unbounded)).take(most) {
            edges.extend(rows.get(collection_name, key)?.map(Row::into_value));
        }
        Ok(edges)
    }
}

/// The keys of the edges the adjacency index lists for `vertex_id` in
/// `direction`, each once, in key order.
fn adjacency_keys<'i>(
    index: &'i AdjacencyIndex,
    vertex_id: &str,
    direction: Direction,
) -> BTreeSet<&'i str> {
    let mut keys = BTreeSet::new();
    if matches!(direction, Direction::Outbound | Direction::Any) {
        keys.extend(index.adjacent(vertex_id, true).map(|edge| &*edge.key));
    }
    if matches!(direction, Direction::Inbound | Direction::Any) {
        keys.extend(index.adjacent(vertex_id, false).map(|edge| &*edge.key));
    }
    keys
}
