//! What the function of a transaction has written so far.

use std::collections::{BTreeSet, HashMap};

use cognigraph_core::{BatchOp, CollectionType, DocumentId, MAX_BATCH_OPS};
use cognigraph_query::value_weight;
use serde_json::Value;

/// About what the notes of one collection, document or edge take in memory
/// apart from the texts in them.
const NOTE: usize = 200;

/// One write, checked against what the transaction sees and not yet kept.
pub(crate) struct Write {
    pub(super) op: BatchOp,
    pub(super) collection: String,
    pub(super) key: String,
    /// As a read will show it; `None` for a deleted one.
    pub(super) document: Option<Value>,
    /// The type of the collection when the write creates it.
    pub(super) creates: Option<CollectionType>,
}

impl Write {
    pub(crate) fn id(&self) -> DocumentId {
        DocumentId {
            collection: self.collection.clone(),
            key: self.key.clone(),
        }
    }
}

/// Why a write was not kept.
pub(crate) enum NoRoom {
    /// The transaction holds as many operations as it may.
    Operations,
    Memory,
}

#[derive(Default)]
pub(super) struct Kept {
    pub(super) ops: Vec<BatchOp>,
    collections: HashMap<String, Collection>,
    /// The type of each collection that was asked for and is there, and of
    /// each one that the writes create.
    types: HashMap<String, CollectionType>,
    weight: u64,
}

/// What was written to one collection.
#[derive(Default)]
struct Collection {
    /// The documents as a read will show them once they are committed; `None`
    /// for a deleted one.
    documents: HashMap<String, Option<Value>>,
    /// The keys of the edges among them, by what they join.
    edges: HashMap<Joint, BTreeSet<String>>,
}

/// From where to where an edge leads, and in which relation.
type Joint = (String, String, String);

fn joint(document: Option<&Value>) -> Option<Joint> {
    let text = |field: &str| document?.get(field)?.as_str().map(str::to_owned);
    let relation = text("relation_type").unwrap_or_default();
    Some((text("_from")?, text("_to")?, relation))
}

impl Collection {
    fn put(&mut self, key: String, document: Option<Value>) {
        if let Some(before) = self.documents.get(&key)
            && let Some(joint) = joint(before.as_ref())
            && let Some(keys) = self.edges.get_mut(&joint)
        {
            keys.remove(&key);
            if keys.is_empty() {
                self.edges.remove(&joint);
            }
        }
        if let Some(joint) = joint(document.as_ref()) {
            self.edges.entry(joint).or_default().insert(key.clone());
        }
        self.documents.insert(key, document);
    }
}

fn op_weight(op: &BatchOp) -> u64 {
    match op {
        BatchOp::Insert { doc, .. }
        | BatchOp::Replace { doc, .. }
        | BatchOp::PutEdge { doc, .. }
        | BatchOp::Upsert { doc, .. } => value_weight(doc),
        BatchOp::Update { merge, .. } => value_weight(merge),
        BatchOp::Delete { .. } => 0,
    }
}

fn document_weight(key: &str, document: Option<&Value>) -> u64 {
    let edge = joint(document).map_or(0, |(from, to, relation)| {
        NOTE + from.len() + to.len() + relation.len() + key.len()
    });
    (NOTE + key.len() + edge) as u64 + document.map_or(0, value_weight)
}

impl Kept {
    /// Keeps a write for the commit unless that would take more than `room`,
    /// and gives the document as a read will show it.
    pub(super) fn keep(
        &mut self,
        write: Write,
        room: Option<u64>,
    ) -> Result<Option<Value>, NoRoom> {
        if self.ops.len() >= MAX_BATCH_OPS {
            return Err(NoRoom::Operations);
        }
        let Write {
            op,
            collection,
            key,
            document,
            creates,
        } = write;
        let known = self.collections.get(&collection);
        // The document takes the place of the one written before.
        let freed = known
            .and_then(|known| known.documents.get(&key))
            .map_or(0, |before| document_weight(&key, before.as_ref()));
        let names = size_of::<BatchOp>() + collection.len() + key.len();
        let noted = if known.is_some() {
            0
        } else {
            NOTE + 2 * collection.len()
        };
        let weight = (self.weight - freed)
            .saturating_add((names + noted) as u64)
            .saturating_add(op_weight(&op))
            .saturating_add(document_weight(&key, document.as_ref()));
        if room.is_some_and(|room| weight > room) {
            return Err(NoRoom::Memory);
        }
        self.weight = weight;
        self.ops.push(op);
        if let Some(kind) = creates {
            self.types.entry(collection.clone()).or_insert(kind);
        }
        let known = self.collections.entry(collection).or_default();
        known.put(key, document.clone());
        Ok(document)
    }

    /// About how many bytes of memory the writes take.
    pub(super) fn weight(&self) -> u64 {
        self.weight
    }

    pub(super) fn touches(&self, collection: &str) -> bool {
        self.collections.contains_key(collection)
    }

    /// The document if it was written: `Some(&None)` when it was deleted.
    pub(super) fn document(&self, collection: &str, key: &str) -> Option<&Option<Value>> {
        self.collections.get(collection)?.documents.get(key)
    }

    /// The first of the written edges from one vertex to another in one
    /// relation.
    pub(super) fn edge(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation: &str,
    ) -> Option<&str> {
        let edges = &self.collections.get(collection)?.edges;
        let joint = (from.to_owned(), to.to_owned(), relation.to_owned());
        edges.get(&joint)?.first().map(String::as_str)
    }

    pub(super) fn type_of(&self, collection: &str) -> Option<CollectionType> {
        self.types.get(collection).copied()
    }

    /// Remembers the type of a collection that is there.
    pub(super) fn found(&mut self, collection: &str, kind: CollectionType) {
        self.types.insert(collection.to_owned(), kind);
    }
}
