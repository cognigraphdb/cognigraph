use std::collections::BTreeMap;

use cognigraph_core::{CogniGraphError, CollectionType, Direction, Result};
use serde_json::{Value, json};
use uuid::Uuid;

use super::NativeState;

pub(super) fn collection_mut<'a>(
    state: &'a mut NativeState,
    name: &str,
    collection_type: CollectionType,
) -> &'a mut BTreeMap<String, Value> {
    state
        .collection_types
        .entry(name.to_string())
        .or_insert(collection_type);
    state.collections.entry(name.to_string()).or_default()
}

pub(super) fn collection<'a>(
    state: &'a NativeState,
    name: &str,
) -> Result<&'a BTreeMap<String, Value>> {
    state
        .collections
        .get(name)
        .ok_or_else(|| CogniGraphError::CollectionNotFound(name.to_string()))
}

/// "collection `notes` is a document collection, not an edge collection":
/// the types in the catalog's words.
pub(crate) fn type_mismatch(name: &str, actual: CollectionType, wanted: CollectionType) -> String {
    let with_article = |kind: CollectionType| match kind {
        CollectionType::Edge => "an edge",
        CollectionType::Document => "a document",
    };
    format!(
        "collection `{name}` is {} collection, not {} collection",
        with_article(actual),
        with_article(wanted)
    )
}

/// Reject writes whose collection exists with a contradicting type. Reads
/// stay permissive; absent collections are handled by the caller.
pub(super) fn check_collection_type(
    state: &NativeState,
    name: &str,
    expected: CollectionType,
) -> Result<()> {
    match state.collection_types.get(name) {
        Some(actual) if *actual != expected => Err(CogniGraphError::ValidationError(
            type_mismatch(name, *actual, expected),
        )),
        _ => Ok(()),
    }
}

/// The shape every stored document has, checked on every write path
/// (create, update, replace, edge upsert, batch, bulk insert and import): a
/// JSON object whose `_key`, when given, is a non-empty string; an edge also
/// has string `_from` and `_to`. Update and replace check the document they
/// would store, so a rewrite cannot take an edge's endpoints away.
pub(super) fn check_shape(collection_type: CollectionType, doc: &Value) -> Result<()> {
    match shape_problem(collection_type, doc) {
        Some(problem) => Err(CogniGraphError::ValidationError(problem)),
        None => Ok(()),
    }
}

/// What is wrong with `doc`'s shape, for callers that word the refusal.
pub(super) fn shape_problem(collection_type: CollectionType, doc: &Value) -> Option<String> {
    let kind = match collection_type {
        CollectionType::Edge => "edge",
        CollectionType::Document => "document",
    };
    let Some(object) = doc.as_object() else {
        return Some(format!("{kind} must be a JSON object"));
    };
    if let Some(key) = object.get("_key")
        && !matches!(key, Value::String(key) if !key.is_empty())
    {
        return Some(format!("{kind} `_key` must be a non-empty string"));
    }
    if collection_type == CollectionType::Edge {
        for end in ["_from", "_to"] {
            if !object.get(end).is_some_and(Value::is_string) {
                return Some(format!("edge missing {end}"));
            }
        }
    }
    None
}

pub(super) fn document_key(doc: &Value) -> String {
    doc.get("_key")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string())
}

pub(super) fn edge_key(edge: &Value) -> String {
    edge.get("_key")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string())
}

/// Stamp backend metadata without changing caller-owned values. Text
/// canonicalization belongs at explicit ingestion/query boundaries; arbitrary
/// strings can be opaque references, hashes, or signed/custodied payloads.
pub(super) fn stamp_document(collection: &str, key: &str, mut doc: Value) -> Value {
    let now = cognigraph_core::timestamp::now_rfc3339();
    super::vectors::drop_marker(&mut doc);
    if let Value::Object(obj) = &mut doc {
        obj.insert("_key".into(), json!(key));
        obj.insert("_id".into(), json!(format!("{collection}/{key}")));
        obj.entry("created_at").or_insert_with(|| json!(now));
        obj.insert("updated_at".into(), json!(now));
    }
    doc
}

pub(super) fn stamp_edge(collection: &str, key: &str, mut edge: Value) -> Value {
    super::vectors::drop_marker(&mut edge);
    if let Value::Object(obj) = &mut edge {
        obj.insert("_key".into(), json!(key));
        obj.insert("_id".into(), json!(format!("{collection}/{key}")));
        obj.entry("relation_type")
            .or_insert_with(|| json!("related_to"));
        obj.entry("confidence").or_insert_with(|| json!(1.0));
    }
    edge
}

pub(super) fn merge_json(base: &mut Value, update: Value) {
    if let (Some(base), Some(update)) = (base.as_object_mut(), update.as_object()) {
        for (key, value) in update {
            base.insert(key.clone(), value.clone());
        }
    }
}

pub(super) fn full_vertex_doc(state: &NativeState, vertex_id: &str) -> Value {
    let Some((collection, key)) = vertex_id.split_once('/') else {
        return json!({ "_id": vertex_id });
    };
    state
        .collections
        .get(collection)
        .and_then(|docs| docs.get(key))
        .cloned()
        .unwrap_or_else(|| json!({ "_id": vertex_id }))
}

pub(super) fn edge_matches(edge: &Value, vertex_id: &str, direction: Direction) -> bool {
    match direction {
        Direction::Outbound => edge.get("_from").and_then(Value::as_str) == Some(vertex_id),
        Direction::Inbound => edge.get("_to").and_then(Value::as_str) == Some(vertex_id),
        Direction::Any => {
            edge.get("_from").and_then(Value::as_str) == Some(vertex_id)
                || edge.get("_to").and_then(Value::as_str) == Some(vertex_id)
        }
    }
}

pub(super) fn next_vertex(edge: &Value, current: &str, direction: Direction) -> Option<String> {
    match direction {
        Direction::Outbound => edge.get("_to").and_then(Value::as_str).map(str::to_string),
        Direction::Inbound => edge
            .get("_from")
            .and_then(Value::as_str)
            .map(str::to_string),
        Direction::Any => {
            let from = edge.get("_from").and_then(Value::as_str)?;
            let to = edge.get("_to").and_then(Value::as_str)?;
            if from == current {
                Some(to.to_string())
            } else {
                Some(from.to_string())
            }
        }
    }
}

pub(super) fn confidence(edge: &Value) -> f64 {
    edge.get("confidence")
        .and_then(Value::as_f64)
        .unwrap_or(1.0)
}

/// Exact cosine of two vectors of equal length; `None` when either is zero.
pub(super) fn cosine(query: &[f64], values: &[f64]) -> Option<f64> {
    if query.is_empty() || query.len() != values.len() {
        return None;
    }
    let mut dot = 0.0;
    let mut doc_norm = 0.0;
    for (q, v) in query.iter().zip(values) {
        dot += q * v;
        doc_norm += v * v;
    }
    let query_norm = query.iter().map(|v| v * v).sum::<f64>().sqrt();
    let doc_norm = doc_norm.sqrt();
    if query_norm == 0.0 || doc_norm == 0.0 {
        return None;
    }
    Some(dot / (query_norm * doc_norm))
}

/// Exact score from the stored JSON, including the range check on this
/// revision of the embedding, without allocating a vector for each hit.
pub(super) fn cosine_from_values(query: &[f64], values: &[Value]) -> Option<f64> {
    if query.is_empty() || query.len() != values.len() {
        return None;
    }
    let mut dot = 0.0;
    let mut doc_norm = 0.0;
    let mut largest = 0.0_f64;
    for (q, v) in query.iter().zip(values) {
        let v = v.as_f64()?;
        largest = largest.max(v.abs());
        dot += q * v;
        doc_norm += v * v;
    }
    let query_norm = query.iter().map(|v| v * v).sum::<f64>().sqrt();
    let doc_norm = doc_norm.sqrt();
    if query_norm == 0.0 || !cognigraph_core::scoring::searchable_magnitudes(largest, doc_norm) {
        return None;
    }
    Some(dot / (query_norm * doc_norm))
}
