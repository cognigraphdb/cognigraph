//! Several reads and writes that count as one step.
//!
//! The function of `graph.transaction` reads through a [`Transaction`], which
//! notes what it reads, and its writes are kept here until the function has
//! ended. Then they are committed as one batch, on the condition that nothing
//! that was read has changed. The store decides that under its writer lock,
//! in one step with the commit, and no lock is held while the script runs.

mod kept;
mod observed;

use std::sync::{Arc, Mutex, MutexGuard};

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionType, EMBEDDING, GraphBackend, ReadSet, Result,
    VECTOR_MARKER, complete_edge, split_vector, type_mismatch,
};
use serde_json::{Map, Value, json};

use kept::Kept;
pub(crate) use kept::{NoRoom, Write};

pub(crate) type Fields = Map<String, Value>;

pub(crate) struct Transaction {
    store: Arc<dyn GraphBackend>,
    reads: ReadSet,
    kept: Mutex<Kept>,
    /// How much memory the reads and writes may take.
    most_memory: Option<u64>,
}

impl Transaction {
    pub(crate) fn new(store: Arc<dyn GraphBackend>, most_memory: Option<u64>) -> Self {
        Self {
            store,
            reads: ReadSet::default(),
            kept: Mutex::default(),
            most_memory,
        }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether what it remembers takes more memory than the script may use.
    pub(crate) fn is_full(&self) -> bool {
        self.most_memory
            .is_some_and(|most| self.reads.weight().saturating_add(self.kept().weight()) > most)
    }

    /// The document as the transaction sees it. A collection that does not
    /// exist has none.
    async fn current(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        match self.get_document(collection, key).await {
            Err(CogniGraphError::CollectionNotFound(_)) => Ok(None),
            found => found,
        }
    }

    /// The document that a write changes.
    async fn existing(&self, collection: &str, key: &str) -> Result<Value> {
        if let Some(document) = self.get_document(collection, key).await? {
            return Ok(document);
        }
        Err(if self.type_of(collection).await?.is_some() {
            CogniGraphError::DocumentNotFound {
                collection: collection.to_owned(),
                key: key.to_owned(),
            }
        } else {
            CogniGraphError::CollectionNotFound(collection.to_owned())
        })
    }

    /// The type of a collection that is there or that the writes create.
    async fn type_of(&self, collection: &str) -> Result<Option<CollectionType>> {
        let known = self.kept().type_of(collection);
        if known.is_some() {
            return Ok(known);
        }
        // Whoever creates or drops the collection from here on has changed
        // something that was read.
        self.watch(collection).await?;
        let there = self.store.list_collections().await?;
        let found = there.into_iter().find(|info| info.name == collection);
        let kind = found.and_then(|info| {
            let kinds = [CollectionType::Document, CollectionType::Edge];
            kinds
                .into_iter()
                .find(|kind| kind.as_str() == info.collection_type)
        });
        if let Some(kind) = kind {
            self.kept().found(collection, kind);
        }
        Ok(kind)
    }

    pub(crate) async fn create(&self, collection: &str, mut doc: Fields) -> Result<Write> {
        let key = match doc.get("_key") {
            None => uuid::Uuid::new_v4().to_string(),
            Some(Value::String(key)) if !key.is_empty() => key.clone(),
            Some(_) => {
                return Err(CogniGraphError::ValidationError(
                    "document `_key` must be a non-empty string".into(),
                ));
            }
        };
        self.expect_type(collection, CollectionType::Document)
            .await?;
        if self.current(collection, &key).await?.is_some() {
            return Err(CogniGraphError::DocumentConflict(format!(
                "{collection}/{key}"
            )));
        }
        doc.insert("_key".into(), json!(key));
        let document = Some(shown(collection, &key, doc.clone()));
        Ok(Write {
            op: BatchOp::Insert {
                collection: collection.to_owned(),
                doc: Value::Object(doc),
            },
            collection: collection.to_owned(),
            key,
            document,
            creates: Some(CollectionType::Document),
        })
    }

    pub(crate) async fn update(&self, collection: &str, key: &str, merge: Fields) -> Result<Write> {
        let mut document = self.existing(collection, key).await?;
        if let Value::Object(fields) = &mut document {
            for (name, value) in &merge {
                if !matches!(name.as_str(), "_key" | "_id" | VECTOR_MARKER) {
                    fields.insert(name.clone(), value.clone());
                }
            }
        }
        // A read never has the vector, so without one in the merge the marker
        // stays as it was.
        if merge.contains_key(EMBEDDING) {
            document = split_vector(document).0;
        }
        Ok(Write {
            op: BatchOp::Update {
                collection: collection.to_owned(),
                key: key.to_owned(),
                merge: Value::Object(merge),
            },
            collection: collection.to_owned(),
            key: key.to_owned(),
            document: Some(document),
            creates: None,
        })
    }

    pub(crate) async fn replace(&self, collection: &str, key: &str, doc: Fields) -> Result<Write> {
        let previous = self.existing(collection, key).await?;
        // A replace that sends the marker back, and no vector, keeps the
        // vector.
        let keeps = !doc.contains_key(EMBEDDING) && doc.contains_key(VECTOR_MARKER);
        let mut document = shown(collection, key, doc.clone());
        if keeps && let Some(marker) = previous.get(VECTOR_MARKER) {
            document[VECTOR_MARKER] = marker.clone();
        }
        Ok(Write {
            op: BatchOp::Replace {
                collection: collection.to_owned(),
                key: key.to_owned(),
                doc: Value::Object(doc),
            },
            collection: collection.to_owned(),
            key: key.to_owned(),
            document: Some(document),
            creates: None,
        })
    }

    /// `None` when there is nothing to delete.
    pub(crate) async fn delete(&self, collection: &str, key: &str) -> Result<Option<Write>> {
        Ok(self.get_document(collection, key).await?.map(|_| Write {
            op: BatchOp::Delete {
                collection: collection.to_owned(),
                key: key.to_owned(),
            },
            collection: collection.to_owned(),
            key: key.to_owned(),
            document: None,
            creates: None,
        }))
    }

    /// Makes the edge, or gives the one that joins the two in this relation
    /// other data.
    pub(crate) async fn upsert_edge(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation: &str,
        mut data: Fields,
    ) -> Result<Write> {
        self.expect_type(collection, CollectionType::Edge).await?;
        let found = self.edge(collection, from, to, relation).await?;
        let key = found.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        data.remove(VECTOR_MARKER);
        for (name, value) in [
            ("_key", key.as_str()),
            ("_from", from),
            ("_to", to),
            ("relation_type", relation),
        ] {
            data.insert(name.into(), json!(value));
        }
        complete_edge(&mut data);
        let document = Some(shown(collection, &key, data.clone()));
        Ok(Write {
            op: BatchOp::PutEdge {
                collection: collection.to_owned(),
                doc: Value::Object(data),
            },
            collection: collection.to_owned(),
            key,
            document,
            creates: Some(CollectionType::Edge),
        })
    }

    /// The key of the edge between two vertices in one relation, the first of
    /// several. Finding a stored one depends on that edge, anything else on
    /// the whole collection.
    async fn edge(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation: &str,
    ) -> Result<Option<String>> {
        self.watch(collection).await?;
        let stored = self.store.edge_keys(collection, from, to, relation);
        let stored = match stored.await {
            Err(CogniGraphError::CollectionNotFound(_)) => Vec::new(),
            keys => keys?,
        };
        let found = {
            let kept = self.kept();
            // One that was written may lead elsewhere now, or be gone.
            let mut unwritten = stored
                .iter()
                .filter(|key| kept.document(collection, key).is_none());
            let stored = unwritten.next().map(String::as_str);
            let written = kept.edge(collection, from, to, relation);
            stored.into_iter().chain(written).min().map(str::to_owned)
        };
        match &found {
            Some(key) if stored.contains(key) => self.note_key(collection, key)?,
            _ => self.note_collection(collection)?,
        }
        Ok(found)
    }

    /// Refuses, as the store does, a document in an edge collection and an
    /// edge in a document collection.
    async fn expect_type(&self, collection: &str, wanted: CollectionType) -> Result<()> {
        match self.type_of(collection).await? {
            Some(actual) if actual != wanted => Err(CogniGraphError::ValidationError(
                type_mismatch(collection, actual, wanted),
            )),
            _ => Ok(()),
        }
    }

    /// Keeps a write for the commit, within what the script may hold, and
    /// gives the document as a read will show it.
    pub(crate) fn keep(&self, write: Write) -> std::result::Result<Option<Value>, NoRoom> {
        let read = self.reads.weight();
        let room = self.most_memory.map(|most| most.saturating_sub(read));
        self.kept().keep(write, room)
    }

    /// Whether somebody else has changed something that was read.
    pub(crate) fn changed(&self) -> bool {
        self.reads.changed()
    }

    pub(crate) fn has_writes(&self) -> bool {
        !self.kept().ops.is_empty()
    }

    /// Writes everything, or nothing and fails: with a conflict when
    /// something that was read has [changed](Self::changed).
    pub(crate) async fn commit(&self) -> Result<()> {
        let ops = std::mem::take(&mut self.kept().ops);
        let commit = self.reads.guard(self.store.execute_batch(ops));
        commit.await.map(drop)
    }
}

/// A new document as a read will show it. The store adds the times when it
/// commits.
fn shown(collection: &str, key: &str, mut fields: Fields) -> Value {
    fields.insert("_key".into(), json!(key));
    fields.insert("_id".into(), json!(format!("{collection}/{key}")));
    split_vector(Value::Object(fields)).0
}
