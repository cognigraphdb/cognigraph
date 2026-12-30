//! Stored vectors are left out of the resident document tree, so a read
//! never copies one. In sidecar and paged modes the store and the sidecar
//! hold them and the tree simply drops them. In embedded mode they are held
//! here instead, packed beside the tree: one `f64` per component rather than
//! a JSON value, read by the quantized index and the exact re-rank, and put
//! back only where the whole document is needed (an index over the vector, an
//! in-memory snapshot).
//!
//! A read cannot show the vector, so it says that one is there: a document
//! whose `embedding` is a non-empty array of numbers is held, and read, with
//! a read-only `_vector: {"dimension": n}`. The marker is made from the vector
//! where that is split off, and stands for it in memory and in the store. It is
//! no field of the document: write paths drop one that a caller wrote, and
//! [`NativeState::whole_document`] takes it off again.

use std::collections::HashMap;

use serde_json::Value;

use super::NativeState;
use super::draft::Draft;
use crate::storage_rows::{VectorWrite, with_vector};
use crate::stored_vector::StoredVector;

pub(super) use cognigraph_core::{EMBEDDING, VECTOR_MARKER as MARKER, split_vector as split};

/// Per collection, per document key.
pub(super) type Vectors = HashMap<String, HashMap<String, StoredVector>>;

/// Drop a marker a caller wrote: only the vector itself makes one.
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
        let vector = vector.filter(|_| keep).map(StoredVector::pack);
        self.put_split(collection, key, doc, vector)
    }

    /// The same for a document as reads return it and the vector to keep
    /// beside it.
    pub(super) fn put_split(
        &mut self,
        collection: &str,
        key: &str,
        doc: Value,
        vector: Option<StoredVector>,
    ) -> &Value {
        match vector {
            Some(vector) => {
                self.vectors
                    .entry(collection.to_string())
                    .or_default()
                    .insert(key.to_string(), vector);
            }
            None => {
                if let Some(vectors) = self.vectors.get_mut(collection) {
                    vectors.remove(key);
                }
            }
        }
        self.put_tree(collection, key, doc)
    }

    /// The same for a changed document: a vector it keeps stays where it is.
    pub(super) fn put_draft(
        &mut self,
        collection: &str,
        key: &str,
        draft: Draft,
        keep: bool,
    ) -> &Value {
        match draft.vector {
            VectorWrite::Given => self.put_resident(collection, key, draft.doc, keep),
            VectorWrite::Kept => self.put_tree(collection, key, draft.doc),
        }
    }

    fn put_tree(&mut self, collection: &str, key: &str, doc: Value) -> &Value {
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
        let doc = self.collections.get(collection)?.get(key)?.clone();
        Some(with_vector(doc, self.vector(collection, key)))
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
