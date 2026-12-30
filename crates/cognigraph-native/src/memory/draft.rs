//! A stored document on its way back to the store. Its vector is most of it,
//! and few writes change it: a write that leaves it alone neither reads nor
//! writes it, unless an index is over it.

use cognigraph_core::Result;
use serde_json::Value;

use super::helpers::{merge_json, stamp_document};
use super::vectors::{EMBEDDING, MARKER, drop_marker, split};
use super::{NativeBackend, NativeState};
use crate::row_form::Form;
use crate::storage::StoreOp;
use crate::storage_rows::VectorWrite;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Draft {
    /// The whole document when its vector is `Given`, and as a read returns it
    /// when that is `Kept`.
    pub(super) doc: Value,
    pub(super) vector: VectorWrite,
}

impl Draft {
    /// A document that is written whole.
    pub(super) fn given(doc: Value) -> Self {
        let vector = VectorWrite::Given;
        Self { doc, vector }
    }

    /// The document with the fields of `patch`, an object.
    pub(super) fn merged(mut self, mut patch: Value) -> Self {
        drop_marker(&mut patch);
        if patch.get(EMBEDDING).is_some() {
            self = Self::given(self.doc);
        }
        merge_json(&mut self.doc, patch);
        self
    }

    /// `doc` in the place of the document `previous`. One that sends back the
    /// marker a read gave it, and no `embedding`, keeps the vector: it is a
    /// read-modify-write of the document, and the read could not carry the
    /// vector. Without the marker, one that names no `embedding` removes the
    /// vector, as it always did.
    pub(super) fn over(previous: Option<&Self>, mut doc: Value) -> Self {
        let sent_back = doc.get(MARKER).is_some() && doc.get(EMBEDDING).is_none();
        drop_marker(&mut doc);
        let (Some(previous), Value::Object(fields), true) = (previous, &mut doc, sent_back) else {
            return Self::given(doc);
        };
        let held = match previous.vector {
            VectorWrite::Given => EMBEDDING,
            VectorWrite::Kept => MARKER,
        };
        if let Some(value) = previous.doc.get(held) {
            fields.insert(held.to_string(), value.clone());
        }
        let vector = previous.vector;
        Self { doc, vector }
    }

    /// The document with its identity and the time of the change.
    pub(super) fn stamped(self, collection: &str, key: &str) -> Self {
        let Self { mut doc, vector } = self;
        let marker = match vector {
            VectorWrite::Given => None,
            VectorWrite::Kept => doc.as_object_mut().and_then(|doc| doc.remove(MARKER)),
        };
        let mut doc = stamp_document(collection, key, doc);
        if let (Some(marker), Value::Object(fields)) = (marker, &mut doc) {
            fields.insert(MARKER.to_string(), marker);
        }
        Self { doc, vector }
    }

    pub(super) fn put<'a>(&'a self, collection: &'a str, key: &'a str) -> StoreOp<'a> {
        StoreOp::PutDocument {
            collection,
            key,
            doc: &self.doc,
            vector: self.vector,
        }
    }

    /// The document as reads return it.
    pub(super) fn into_read(self) -> Value {
        match self.vector {
            VectorWrite::Given => split(self.doc).0,
            VectorWrite::Kept => self.doc,
        }
    }
}

impl NativeBackend {
    /// The stored document, to change it or to find what the indexes have of
    /// it. It is whole only when one of them is over its vector.
    pub(super) fn draft_of(
        &self,
        state: &NativeState,
        collection: &str,
        key: &str,
    ) -> Result<Option<Draft>> {
        let defs = state.indexes.get(collection).into_iter().flatten();
        if Form::for_indexes(defs) == Form::Stored {
            let doc = self.stored_document(state, collection, key)?;
            return Ok(doc.map(Draft::given));
        }
        let doc = if !self.contains_in(state, collection, key) {
            None
        } else if self.paged() {
            let snapshot = self.require_store()?.snapshot()?;
            let row = snapshot.read_document(collection, key)?;
            row.map(|(doc, _)| doc)
        } else {
            let docs = state.collections.get(collection);
            docs.and_then(|docs| docs.get(key)).cloned()
        };
        let vector = VectorWrite::Kept;
        Ok(doc.map(|doc| Draft { doc, vector }))
    }
}

#[cfg(test)]
#[path = "draft_tests.rs"]
mod tests;
