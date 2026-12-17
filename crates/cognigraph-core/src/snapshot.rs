//! Facts about the snapshot format that the server and its clients share:
//! how large one import request may be, which collections must arrive
//! together in the last request, how an export is written out in chunks,
//! and where an imported document's identity comes from.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::error::{CogniGraphError, Result};

/// The largest snapshot body one import request may carry. A snapshot of
/// any size is restored by sending it in parts below this limit; import is
/// additive, so parts apply one after another.
pub const IMPORT_BODY_LIMIT: usize = 1024 * 1024 * 1024;

/// Semantic authority and deterministically derived graph collections. They
/// keep ordinary names so generic reads work; only typed internal workflows
/// write them.
pub const MANAGED_COLLECTIONS: [&str; 8] = [
    "space_types",
    "neurons",
    "review_policies",
    "eval_specs",
    "entities",
    "chunks",
    "mentions",
    "facts",
];

/// Machine-generated retrieval side views.
pub const SIDE_VIEWS_COLLECTION: &str = "side_views";

/// Ledger of what the construction gates refused.
pub const REFUSALS_COLLECTION: &str = "construction_refusals";

/// Machine-generated, non-authoritative collections with ordinary names.
pub const GENERATED_COLLECTIONS: [&str; 3] =
    [SIDE_VIEWS_COLLECTION, "fact_semantics", REFUSALS_COLLECTION];

/// Whether `name` is a control collection (its name starts with `_`). An
/// Enterprise import validates the governance records these hold from the
/// request body itself, against each other and against the store, so a
/// snapshot's control collections are sent together, in one request, after
/// everything else. Managed and generated records are checked through the
/// store (what earlier requests imported) when that last request arrives, so
/// they are sent in parts like application data, before it.
pub fn imported_last(name: &str) -> bool {
    name.starts_with('_')
}

/// A snapshot as consecutive pieces of its JSON text. Joined, the pieces are
/// one JSON document in the `export_snapshot` format; a backend can produce
/// them without building the whole snapshot or holding a lock while they
/// are consumed.
pub type SnapshotChunks = Box<dyn Iterator<Item = Result<Vec<u8>>> + Send>;

type Keep = dyn Fn(&str, &str, &Value) -> bool + Send + Sync;

/// Which documents of some collections an export leaves out. Documents of
/// other collections are always kept, and a backend reads only the named
/// collections' documents to decide; the collections themselves (type and
/// indexes) are always written.
#[derive(Clone)]
pub struct DocumentFilter {
    collections: BTreeSet<String>,
    keep: Arc<Keep>,
}

impl DocumentFilter {
    /// `keep(collection, key, document)` decides for the documents of
    /// `collections`.
    pub fn new(
        collections: impl IntoIterator<Item = impl Into<String>>,
        keep: impl Fn(&str, &str, &Value) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            collections: collections.into_iter().map(Into::into).collect(),
            keep: Arc::new(keep),
        }
    }

    /// Whether the documents of `collection` are decided by this filter.
    pub fn applies_to(&self, collection: &str) -> bool {
        self.collections.contains(collection)
    }

    /// Whether the export keeps this document.
    pub fn keeps(&self, collection: &str, key: &str, document: &Value) -> bool {
        !self.applies_to(collection) || (self.keep)(collection, key, document)
    }

    /// Remove from a built snapshot the documents this filter does not keep.
    pub fn retain(&self, snapshot: &mut Value) {
        let Some(collections) = snapshot
            .get_mut("collections")
            .and_then(Value::as_object_mut)
        else {
            return;
        };
        for (name, entry) in collections.iter_mut() {
            if !self.applies_to(name) {
                continue;
            }
            if let Some(documents) = entry.get_mut("documents").and_then(Value::as_object_mut) {
                documents.retain(|key, document| self.keeps(name, key, document));
            }
        }
    }
}

/// The size a chunk is filled to before it is handed out. A chunk is larger
/// only by the one document that crossed this size.
pub const CHUNK_BYTES: usize = 64 * 1024;

/// Write an already built snapshot out in chunks, one document at a time,
/// releasing each document as it is written. Within a collection, its
/// settings (`type`, `indexes`) come before its documents. Anything that is
/// not a snapshot of the usual shape is written whole.
pub fn value_chunks(snapshot: Value) -> SnapshotChunks {
    let Value::Object(mut root) = snapshot else {
        return whole(snapshot);
    };
    let streamable = root
        .get("collections")
        .and_then(Value::as_object)
        .is_some_and(|collections| {
            collections.values().all(|entry| {
                entry
                    .as_object()
                    .is_some_and(|entry| entry.get("documents").is_none_or(Value::is_object))
            })
        });
    if !streamable {
        return whole(Value::Object(root));
    }
    let Some(Value::Object(collections)) = root.remove("collections") else {
        return whole(Value::Object(root));
    };
    let mut buf = vec![b'{'];
    for (field, value) in &root {
        write_json(&mut buf, field);
        buf.push(b':');
        write_json(&mut buf, value);
        buf.push(b',');
    }
    buf.extend_from_slice(br#""collections":{"#);
    Box::new(ValueChunks {
        buf,
        collections: collections.into_iter(),
        documents: None,
        first_collection: true,
        first_document: true,
        finished: false,
    })
}

fn whole(value: Value) -> SnapshotChunks {
    Box::new(std::iter::once(
        serde_json::to_vec(&value).map_err(|e| CogniGraphError::BackendError(e.to_string())),
    ))
}

fn write_json(buf: &mut Vec<u8>, value: &(impl serde::Serialize + ?Sized)) {
    // Serializing a `Value` or a string into memory cannot fail.
    let _ = serde_json::to_writer(&mut *buf, value);
}

struct ValueChunks {
    buf: Vec<u8>,
    collections: serde_json::map::IntoIter,
    documents: Option<serde_json::map::IntoIter>,
    first_collection: bool,
    first_document: bool,
    finished: bool,
}

impl Iterator for ValueChunks {
    type Item = Result<Vec<u8>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        while self.buf.len() < CHUNK_BYTES {
            if let Some(documents) = &mut self.documents {
                match documents.next() {
                    Some((key, document)) => {
                        if !self.first_document {
                            self.buf.push(b',');
                        }
                        self.first_document = false;
                        write_json(&mut self.buf, &key);
                        self.buf.push(b':');
                        write_json(&mut self.buf, &document);
                    }
                    None => {
                        self.documents = None;
                        self.buf.extend_from_slice(b"}}");
                    }
                }
                continue;
            }
            let Some((name, Value::Object(mut entry))) = self.collections.next() else {
                self.buf.extend_from_slice(b"}}");
                self.finished = true;
                break;
            };
            if !self.first_collection {
                self.buf.push(b',');
            }
            self.first_collection = false;
            write_json(&mut self.buf, &name);
            self.buf.extend_from_slice(b":{");
            let documents = entry.remove("documents");
            let mut first = true;
            for (field, value) in &entry {
                if !first {
                    self.buf.push(b',');
                }
                first = false;
                write_json(&mut self.buf, field);
                self.buf.push(b':');
                write_json(&mut self.buf, value);
            }
            match documents {
                Some(Value::Object(documents)) => {
                    if !first {
                        self.buf.push(b',');
                    }
                    self.buf.extend_from_slice(br#""documents":{"#);
                    self.documents = Some(documents.into_iter());
                    self.first_document = true;
                }
                _ => self.buf.push(b'}'),
            }
        }
        Some(Ok(std::mem::take(&mut self.buf)))
    }
}

// A snapshot document's identity is where the snapshot puts it: its
// collection and its key in that collection's `documents` map. A document
// that leaves out `_key` or `_id` is given them, since search and traversal
// read a document's identity from the document; one that states either
// differently, or is not an object, is refused.

/// Check every collection entry and every document of it, so that an import
/// refuses before it writes anything.
pub fn check_document_identity(collections: &Map<String, Value>) -> Result<()> {
    for (name, entry) in collections {
        check_collection_entry(name, entry)?;
        let Some(docs) = entry.get("documents").and_then(Value::as_object) else {
            continue;
        };
        for (key, doc) in docs {
            check_document(name, key, doc)?;
        }
    }
    Ok(())
}

/// A collection entry is an object. Each of its members an export writes
/// may be left out (`type` then means "document", `indexes` none and
/// `documents` an empty collection), but one that is given has the shape an
/// export writes: `type` "document" or "edge", `indexes` an array and
/// `documents` a key-to-document map. Anything else, null included, is
/// refused rather than read as absent, so a restore cannot succeed while
/// leaving out the records or constraints it was given.
pub fn check_collection_entry(name: &str, entry: &Value) -> Result<()> {
    let refuse = |what: &str| {
        Err(CogniGraphError::ValidationError(format!(
            "snapshot collection `{name}`: {what}"
        )))
    };
    let Some(entry) = entry.as_object() else {
        return refuse("the entry must be an object");
    };
    match entry.get("type") {
        None => {}
        Some(Value::String(kind)) if kind == "document" || kind == "edge" => {}
        Some(other) => {
            return refuse(&format!(
                "`type` must be \"document\" or \"edge\", not {other}"
            ));
        }
    }
    if entry
        .get("indexes")
        .is_some_and(|indexes| !indexes.is_array())
    {
        return refuse("`indexes` must be an array of index definitions");
    }
    if entry.get("documents").is_some_and(|docs| !docs.is_object()) {
        return refuse("`documents` must be an object mapping each key to its document");
    }
    Ok(())
}

/// Check a single snapshot document without cloning it or filling in omitted
/// identities. Streaming readers can apply the same rule as the store.
pub fn check_document<'a>(
    collection: &str,
    key: &str,
    doc: &'a Value,
) -> Result<&'a Map<String, Value>> {
    let refuse = |what: String| {
        CogniGraphError::ValidationError(format!(
            "snapshot document `{key}` in `{collection}`: {what}"
        ))
    };
    let Some(object) = doc.as_object() else {
        return Err(refuse("must be a JSON object".into()));
    };
    match object.get("_key") {
        None => {}
        Some(Value::String(given)) if given == key => {}
        Some(given) => return Err(refuse(format!("`_key` is {given}, not \"{key}\""))),
    }
    if let Some(given) = object.get("_id") {
        let id = format!("{collection}/{key}");
        if given != &id {
            return Err(refuse(format!("`_id` is {given}, not \"{id}\"")));
        }
    }
    Ok(object)
}

/// The document with its `_key` and `_id`: as given when it states both,
/// otherwise a copy with the missing ones added.
pub fn identified_document<'a>(
    collection: &str,
    key: &str,
    doc: &'a Value,
) -> Result<Cow<'a, Value>> {
    let object = check_document(collection, key, doc)?;
    if object.contains_key("_key") && object.contains_key("_id") {
        return Ok(Cow::Borrowed(doc));
    }
    let mut owned = object.clone();
    owned.entry("_key").or_insert_with(|| json!(key));
    owned
        .entry("_id")
        .or_insert_with(|| json!(format!("{collection}/{key}")));
    Ok(Cow::Owned(Value::Object(owned)))
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
