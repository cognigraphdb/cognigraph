//! Stored vectors are left out of the resident document tree, so a read
//! never copies one. In sidecar and paged modes the store and the sidecar
//! hold them and the tree simply drops them. In embedded mode they are held
//! here instead, packed beside the tree: one `f64` per component rather than
//! a JSON value, read by the quantized index and the exact re-rank, and put
//! back only where the whole stored document is needed (a partial update,
//! index bookkeeping, an in-memory snapshot).
//!
//! A read cannot show the vector, so it says that one is there: a document
//! whose `embedding` is a non-empty array of numbers is held, and read, with
//! a read-only `_vector: {"dimension": n}`. The marker is derived here, where
//! every mode splits the vector off, and is never stored: write paths drop a
//! written marker and [`NativeState::whole_document`] takes it off again.
//!
//! The packing is exact: a component written as a JSON integer is put back
//! as one, and an `embedding` that is not an array of numbers each exactly
//! representable as an `f64` is held as written.

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::{Number, Value, json};

use super::NativeState;

pub(super) const EMBEDDING: &str = "embedding";

/// The read-only field that tells a read a stored vector is there.
pub(super) const MARKER: &str = "_vector";

/// Integers above this magnitude are not all representable as `f64`.
const EXACT_INTEGER: u64 = 1 << 53;

/// An `embedding` held beside the resident document tree.
#[derive(Debug, Clone)]
pub(super) enum StoredVector {
    /// Numbers, one `f64` each; `integers` marks, one bit per component,
    /// those written as JSON integers (absent when there are none).
    Packed {
        values: Box<[f64]>,
        integers: Option<Box<[u64]>>,
    },
    /// Anything else, as written.
    Other(Value),
}

/// Per collection, per document key.
pub(super) type Vectors = HashMap<String, HashMap<String, StoredVector>>;

impl StoredVector {
    pub(super) fn pack(value: Value) -> Self {
        let Value::Array(items) = &value else {
            return Self::Other(value);
        };
        let mut values = Vec::with_capacity(items.len());
        let mut integers: Option<Vec<u64>> = None;
        for (position, item) in items.iter().enumerate() {
            let Value::Number(number) = item else {
                return Self::Other(value);
            };
            let component = if let Some(unsigned) = number.as_u64() {
                if unsigned > EXACT_INTEGER {
                    return Self::Other(value);
                }
                unsigned as f64
            } else if let Some(signed) = number.as_i64() {
                if signed.unsigned_abs() > EXACT_INTEGER {
                    return Self::Other(value);
                }
                signed as f64
            } else {
                match number.as_f64() {
                    Some(float) => float,
                    None => return Self::Other(value),
                }
            };
            if !number.is_f64() {
                let words = integers.get_or_insert_with(|| vec![0; items.len().div_ceil(64)]);
                words[position / 64] |= 1 << (position % 64);
            }
            values.push(component);
        }
        Self::Packed {
            values: values.into(),
            integers: integers.map(Vec::into_boxed_slice),
        }
    }

    /// The value as it was written.
    pub(super) fn to_value(&self) -> Value {
        match self {
            Self::Other(value) => value.clone(),
            Self::Packed { values, integers } => Value::Array(
                values
                    .iter()
                    .enumerate()
                    .map(|(position, &component)| {
                        let integer = integers.as_ref().is_some_and(|words| {
                            words[position / 64] & (1 << (position % 64)) != 0
                        });
                        if !integer {
                            return Number::from_f64(component).map_or(Value::Null, Value::Number);
                        }
                        if component < 0.0 {
                            Value::Number(Number::from(component as i64))
                        } else {
                            Value::Number(Number::from(component as u64))
                        }
                    })
                    .collect(),
            ),
        }
    }

    /// The components a search scores, when every one is a number.
    pub(super) fn numbers(&self) -> Option<Cow<'_, [f64]>> {
        match self {
            Self::Packed { values, .. } => Some(Cow::Borrowed(values)),
            Self::Other(value) => value
                .as_array()?
                .iter()
                .map(Value::as_f64)
                .collect::<Option<Vec<_>>>()
                .map(Cow::Owned),
        }
    }
}

/// `doc` as reads see it, and the `embedding` it had: the vector is taken
/// out and, when it is one a search can score, marked in its place.
pub(super) fn split(mut doc: Value) -> (Value, Option<Value>) {
    let vector = match &mut doc {
        Value::Object(object) => {
            object.remove(MARKER);
            let vector = object.remove(EMBEDDING);
            if let Some(marker) = vector.as_ref().and_then(marker) {
                object.insert(MARKER.to_string(), marker);
            }
            vector
        }
        _ => None,
    };
    (doc, vector)
}

/// The marker for an `embedding`: its dimension, when it is a non-empty
/// array of numbers.
fn marker(vector: &Value) -> Option<Value> {
    let components = vector.as_array()?;
    (!components.is_empty() && components.iter().all(Value::is_number))
        .then(|| json!({ "dimension": components.len() }))
}

/// A replace that sends back the marker a read gave it, and no `embedding`,
/// keeps the stored vector: it is a read-modify-write of the document, and
/// the read could not carry the vector. Without the marker, a replace that
/// names no `embedding` removes the vector, as it always did.
pub(super) fn keep_read_vector(doc: &mut Value, previous: Option<&Value>) {
    let Value::Object(object) = doc else {
        return;
    };
    if object.contains_key(EMBEDDING) || !object.contains_key(MARKER) {
        return;
    }
    if let Some(vector) = previous.and_then(|previous| previous.get(EMBEDDING)) {
        object.insert(EMBEDDING.to_string(), vector.clone());
    }
}

/// Drop a marker a caller wrote: it is derived on reads, never stored.
pub(super) fn drop_marker(doc: &mut Value) {
    if let Value::Object(object) = doc {
        object.remove(MARKER);
    }
}

impl NativeState {
    /// Put `doc` in the resident tree of `collection` and its vector, if
    /// any and if `keep` is given, beside it. Returns the document as the
    /// tree holds it.
    pub(super) fn put_resident(
        &mut self,
        collection: &str,
        key: &str,
        doc: Value,
        keep: bool,
    ) -> &Value {
        let (doc, vector) = split(doc);
        match vector.filter(|_| keep) {
            Some(vector) => {
                self.vectors
                    .entry(collection.to_string())
                    .or_default()
                    .insert(key.to_string(), StoredVector::pack(vector));
            }
            None => {
                if let Some(vectors) = self.vectors.get_mut(collection) {
                    vectors.remove(key);
                }
            }
        }
        let docs = self.collections.entry(collection.to_string()).or_default();
        docs.insert(key.to_string(), doc);
        docs.get(key).expect("just inserted")
    }

    /// Take `key` out of the resident tree and its vector with it.
    pub(super) fn remove_resident(&mut self, collection: &str, key: &str) -> bool {
        if let Some(vectors) = self.vectors.get_mut(collection) {
            vectors.remove(key);
        }
        self.collections
            .get_mut(collection)
            .is_some_and(|docs| docs.remove(key).is_some())
    }

    /// The resident document with its vector put back: the document as
    /// stored.
    pub(super) fn whole_document(&self, collection: &str, key: &str) -> Option<Value> {
        let mut doc = self.collections.get(collection)?.get(key)?.clone();
        drop_marker(&mut doc);
        if let Some(vector) = self.vector(collection, key)
            && let Value::Object(object) = &mut doc
        {
            object.insert(EMBEDDING.to_string(), vector.to_value());
        }
        Some(doc)
    }

    pub(super) fn vector(&self, collection: &str, key: &str) -> Option<&StoredVector> {
        self.vectors.get(collection)?.get(key)
    }

    pub(super) fn forget_vectors(&mut self, collection: &str) {
        self.vectors.remove(collection);
    }
}

#[cfg(test)]
#[path = "vectors_tests.rs"]
mod tests;
