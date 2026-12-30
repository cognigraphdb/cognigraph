//! The two rows of a stored document. `documents` has it as a read returns
//! it, with the read marker where its `embedding` was, and `vectors` has the
//! `embedding`. Most reads need no vector, whose numbers are most of a
//! document, and take the first row alone. Both are written in one
//! transaction. A document whose vector is missing, or is not of the length
//! that the marker tells, is refused by a read that puts the two together.

use std::iter::Peekable;
use std::ops::Bound;

use cognigraph_core::{
    EMBEDDING, Result, VECTOR_MARKER, split_vector, vector_dimension, vector_marker,
};
use redb::{OwnedAccessGuard, ReadTransaction, ReadableTable, Table, TableDefinition, TableError};
use serde_json::{Map, Value};

use crate::storage::{DOCUMENTS, SEP, composite_key, parse_stored, store_err};
use crate::stored_vector::StoredVector;

/// `"{collection}\0{key}"`, as in `documents` -> [`StoredVector::to_bytes`].
pub(crate) const VECTORS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("vectors");

/// What a write of a document does to its stored vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VectorWrite {
    /// The document is written whole: its `embedding` is stored, and when it
    /// has none, a stored one is removed.
    Given,
    /// The document is as a read returned it, and the vector stays as it is
    /// stored.
    Kept,
}

/// The text of a whole document as a read returns it. It is written without a
/// copy of the document, whose vector would be most of that.
fn read_text(fields: &Map<String, Value>) -> Result<String> {
    let mut out = Vec::new();
    let dimension = fields.get(EMBEDDING).and_then(vector_dimension);
    let marker = dimension.map(vector_marker);
    let marker = marker.map(|marker| move |out: &mut _| serde_json::to_writer(out, &marker));
    write_object(&mut out, fields, VECTOR_MARKER, marker)?;
    String::from_utf8(out).map_err(store_err)
}

/// Appends an object with `fields`, but without a vector and its marker, and
/// with the field `name` that `value` writes at its place among them.
fn write_object(
    out: &mut Vec<u8>,
    fields: &Map<String, Value>,
    name: &str,
    mut value: Option<impl FnOnce(&mut Vec<u8>) -> serde_json::Result<()>>,
) -> Result<()> {
    out.push(b'{');
    for (field, held) in fields {
        if field == EMBEDDING || field == VECTOR_MARKER {
            continue;
        }
        if field.as_str() > name
            && let Some(value) = value.take()
        {
            write_field(out, name, value)?;
        }
        write_field(out, field, |out| serde_json::to_writer(out, held))?;
    }
    if let Some(value) = value {
        write_field(out, name, value)?;
    }
    out.push(b'}');
    Ok(())
}

fn write_field(
    out: &mut Vec<u8>,
    name: &str,
    value: impl FnOnce(&mut Vec<u8>) -> serde_json::Result<()>,
) -> Result<()> {
    if out.last() != Some(&b'{') {
        out.push(b',');
    }
    serde_json::to_writer(&mut *out, name).map_err(store_err)?;
    out.push(b':');
    value(out).map_err(store_err)
}

/// The tables documents are in, open for writing.
pub(crate) struct DocumentTables<'t> {
    documents: Table<'t, &'static str, &'static str>,
    vectors: Table<'t, &'static str, &'static [u8]>,
}

impl<'t> DocumentTables<'t> {
    pub(crate) fn open(txn: &'t redb::WriteTransaction) -> Result<Self> {
        Ok(Self {
            documents: txn.open_table(DOCUMENTS).map_err(store_err)?,
            vectors: txn.open_table(VECTORS).map_err(store_err)?,
        })
    }

    pub(crate) fn put(&mut self, composite: &str, doc: &Value, vector: VectorWrite) -> Result<()> {
        let text = match (doc, vector) {
            (Value::Object(fields), VectorWrite::Given) => read_text(fields)?,
            _ => serde_json::to_string(doc).map_err(store_err)?,
        };
        self.put_text(composite, &text)?;
        if vector == VectorWrite::Given {
            match doc.get(EMBEDDING) {
                Some(vector) => self.put_vector(composite, &StoredVector::bytes_of(vector))?,
                None => drop(self.vectors.remove(composite).map_err(store_err)?),
            }
        }
        Ok(())
    }

    pub(crate) fn put_text(&mut self, composite: &str, text: &str) -> Result<()> {
        self.documents.insert(composite, text).map_err(store_err)?;
        Ok(())
    }

    pub(crate) fn put_vector(&mut self, composite: &str, bytes: &[u8]) -> Result<()> {
        self.vectors.insert(composite, bytes).map_err(store_err)?;
        Ok(())
    }

    pub(crate) fn remove(&mut self, composite: &str) -> Result<()> {
        self.documents.remove(composite).map_err(store_err)?;
        self.vectors.remove(composite).map_err(store_err)?;
        Ok(())
    }

    /// Removes every document of `collection`.
    pub(crate) fn remove_collection(&mut self, collection: &str) -> Result<()> {
        let prefix = format!("{collection}{SEP}");
        for key in keys_with_prefix(&self.documents, &prefix)? {
            self.documents.remove(key.as_str()).map_err(store_err)?;
        }
        for key in keys_with_prefix(&self.vectors, &prefix)? {
            self.vectors.remove(key.as_str()).map_err(store_err)?;
        }
        Ok(())
    }
}

/// Every key of `table` that starts with `prefix`. Prefixes end in the
/// NUL separator, so the exclusive upper bound is the prefix with that
/// final NUL replaced by the next byte: everything under the prefix sorts
/// below it and nothing else sorts between.
pub(crate) fn keys_with_prefix<V: redb::Value + 'static>(
    table: &impl ReadableTable<&'static str, V>,
    prefix: &str,
) -> Result<Vec<String>> {
    let base = prefix.strip_suffix(SEP).unwrap_or(prefix);
    let end = format!("{base}\u{1}");
    table
        .range(prefix..end.as_str())
        .map_err(store_err)?
        .map(|entry| entry.map(|(key, _)| key.value().to_string()))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(store_err)
}

/// The vector of the document `doc`, which is as its row has it, from the
/// bytes that are stored for it.
pub(crate) fn vector_of(
    composite: &str,
    doc: &Value,
    bytes: Option<&[u8]>,
) -> Result<Option<StoredVector>> {
    find_vector(doc, bytes).map_err(|problem| unreadable_vector(composite, &problem))
}

/// The same, or only what is wrong with the vector.
pub(crate) fn find_vector(
    doc: &Value,
    bytes: Option<&[u8]>,
) -> std::result::Result<Option<StoredVector>, String> {
    let vector = bytes.map(StoredVector::from_bytes).transpose()?;
    let told = doc.get(VECTOR_MARKER);
    if vector.is_none() && told.is_some() {
        return Err("it is missing".into());
    }
    let told = told.map(|marker| marker["dimension"].as_u64());
    let found = vector.as_ref().and_then(StoredVector::dimension);
    if told != found.map(|numbers| Some(numbers as u64)) {
        let told = told.flatten().unwrap_or_default();
        return Err(format!(
            "it has {} numbers, and {told} by its document",
            found.unwrap_or_default()
        ));
    }
    Ok(vector)
}

pub(crate) fn read_vector(composite: &str, bytes: &[u8]) -> Result<StoredVector> {
    StoredVector::from_bytes(bytes).map_err(|problem| unreadable_vector(composite, &problem))
}

fn unreadable_vector(composite: &str, problem: &str) -> cognigraph_core::CogniGraphError {
    let (collection, key) = composite.split_once(SEP).unwrap_or((composite, ""));
    store_err(format!(
        "the vector of the stored document `{collection}/{key}` cannot be read: {problem}"
    ))
}

/// The whole document: `doc`, which is as its row has it, with its vector in
/// the place of the marker.
pub(crate) fn with_vector(mut doc: Value, vector: Option<&StoredVector>) -> Value {
    if let Value::Object(fields) = &mut doc {
        fields.remove(VECTOR_MARKER);
        if let Some(vector) = vector {
            fields.insert(EMBEDDING.to_string(), vector.to_value());
        }
    }
    doc
}

/// The whole document from the text of its row and the bytes of its vector.
pub(crate) fn whole(composite: &str, text: &str, bytes: Option<&[u8]>) -> Result<Value> {
    let doc = parse_stored(composite, text)?;
    let vector = vector_of(composite, &doc, bytes)?;
    Ok(with_vector(doc, vector.as_ref()))
}

/// How the marker of a document, or of an object in it, starts.
const MARKER_IN_TEXT: &str = "\"_vector\":";

/// Appends the text of the whole document, its fields in the order that a
/// document has them in, from the text of its row and the bytes of its vector.
pub(crate) fn write_whole(
    out: &mut Vec<u8>,
    composite: &str,
    text: &str,
    bytes: Option<&[u8]>,
) -> Result<()> {
    if bytes.is_some() || text.contains(MARKER_IN_TEXT) {
        let doc = parse_stored(composite, text)?;
        let vector = vector_of(composite, &doc, bytes)?;
        if let (Value::Object(fields), Some(vector)) = (&doc, vector) {
            let value = Some(|out: &mut Vec<u8>| vector.write_json(out));
            return write_object(out, fields, EMBEDDING, value);
        }
    }
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

/// The vectors of a range of documents, for a walk over those documents in
/// the order of their keys.
pub(crate) struct Vectors(Peekable<redb::OwnedRange<&'static str, &'static [u8]>>);

impl Vectors {
    /// Of `collection`, or of every document.
    pub(crate) fn open(txn: &ReadTransaction, collection: Option<&str>) -> Result<Self> {
        let table = txn.open_table(VECTORS).map_err(store_err)?;
        let start = collection.map(|name| composite_key(name, ""));
        let end = collection.map(|name| format!("{name}\u{1}"));
        let from = start.as_deref().map_or(Bound::Unbounded, Bound::Included);
        let to = end.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
        let rows = table.range_owned((from, to)).map_err(store_err)?;
        Ok(Self(rows.peekable()))
    }

    /// The same of a store whose format may be an earlier one, which has them
    /// in the documents and not here.
    pub(crate) fn open_if_apart(
        txn: &ReadTransaction,
        collection: Option<&str>,
    ) -> Result<Option<Self>> {
        match txn.open_table(VECTORS) {
            Err(TableError::TableDoesNotExist(_)) => Ok(None),
            _ => Self::open(txn, collection).map(Some),
        }
    }

    /// The bytes of the vector of `composite`, which comes after every
    /// document asked for before.
    pub(crate) fn of(
        &mut self,
        composite: &str,
    ) -> Result<Option<OwnedAccessGuard<&'static [u8]>>> {
        // A failed read ends the walk with its error.
        let wanted = |row: &redb::Result<(OwnedAccessGuard<&'static str>, _), _>| match row {
            Ok((key, _)) => key.value() <= composite,
            Err(_) => true,
        };
        while let Some(row) = self.0.next_if(wanted) {
            let (key, bytes) = row.map_err(store_err)?;
            if key.value() == composite {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }
}

/// How an earlier format stored a document: whole, as text.
pub(crate) fn parts_of(doc: Value) -> (Value, Option<Vec<u8>>) {
    let (doc, vector) = split_vector(doc);
    (doc, vector.as_ref().map(StoredVector::bytes_of))
}

#[cfg(test)]
#[path = "storage_rows_tests.rs"]
pub(crate) mod tests;
