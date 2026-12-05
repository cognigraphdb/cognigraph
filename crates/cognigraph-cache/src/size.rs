//! In-memory size estimates for the result cache's byte budget.
//!
//! The estimate counts what the cache holds per entry: the value nodes and
//! their text, map keys, the cache key's strings and the indexed query
//! vector. Allocator rounding and map node slack are not counted, so the
//! estimate is below the true footprint by a roughly constant factor; it is
//! a budget for comparison, not an accounting of the heap.

use std::mem::size_of;

use cognigraph_core::SearchHit;
use serde_json::Value;

use crate::types::CacheKey;

/// Estimated bytes of a JSON value: one node per value plus its text.
pub fn value_bytes(value: &Value) -> usize {
    size_of::<Value>()
        + match value {
            Value::Null | Value::Bool(_) | Value::Number(_) => 0,
            Value::String(text) => text.len(),
            Value::Array(items) => items.iter().map(value_bytes).sum(),
            Value::Object(map) => map
                .iter()
                .map(|(name, item)| size_of::<String>() + name.len() + value_bytes(item))
                .sum(),
        }
}

fn key_bytes(key: &CacheKey) -> usize {
    size_of::<CacheKey>() + key.collection.len() + key.normalized_query.len() + key.params.len()
}

/// Estimated bytes of one result entry: its key, rows and metadata, plus the
/// similarity-index row (a second key and the query vector) when indexed.
pub fn entry_bytes(
    key: &CacheKey,
    hits: &[SearchHit],
    meta: Option<&Value>,
    indexed_dimensions: Option<usize>,
) -> usize {
    let rows: usize = hits
        .iter()
        .map(|hit| {
            size_of::<SearchHit>()
                + value_bytes(&hit.document)
                + hit.source.as_ref().map_or(0, String::len)
        })
        .sum();
    let index = indexed_dimensions.map_or(0, |dimensions| {
        key_bytes(key) + size_of::<Vec<f64>>() + dimensions * size_of::<f64>()
    });
    key_bytes(key) + rows + meta.map_or(0, value_bytes) + index
}
