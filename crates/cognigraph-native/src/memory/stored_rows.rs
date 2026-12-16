//! Rows in their stored form for index builds, and the check that makes
//! unique entries over the vector fields whole when a store opens.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use cognigraph_core::{IndexDef, Result};
use serde_json::Value;

use super::indexes::{index_name, portable_name, reads_marker, value_key};
use super::{NativeBackend, NativeState};

impl NativeBackend {
    /// Visit each row of `collection` in its stored form: with its vector
    /// and without the read marker, the form every write derives its index
    /// entries from. A resident tree holds each row with the vector taken
    /// out, so entries built from it would not match the ones a later write
    /// of the same row adds or removes.
    pub(super) fn for_each_stored_document(
        &self,
        state: &NativeState,
        collection: &str,
        mut visit: impl FnMut(&str, &Value) -> Result<()>,
    ) -> Result<()> {
        if self.paged() {
            if let Some(store) = &self.store
                && state.keys.contains_key(collection)
            {
                store.for_each_document(collection, |key, doc| visit(&key, &doc))?;
            }
            return Ok(());
        }
        let Some(docs) = state.collections.get(collection) else {
            return Ok(());
        };
        for key in docs.keys() {
            if let Some(doc) = self.stored_document(state, collection, key)? {
                visit(key, &doc)?;
            }
        }
        Ok(())
    }

    /// Rebuild, from the stored rows, the entries of every unique index over
    /// `embedding`, and return the values more than one row holds. Before
    /// index builds read the stored form, a resident store could persist
    /// such a constraint without the entries of the rows it was declared
    /// over, and then admit duplicates of them. Opening a store runs this,
    /// so those entries are whole again and every later write is checked;
    /// rows that already duplicate each other are logged, as the constraint
    /// cannot repair them, and their value stays reserved until the last of
    /// them leaves (`shared_holders.rs`). A definition over the read
    /// marker, which an earlier version accepted, holds nothing and answers
    /// no lookup; it is logged so it can be dropped.
    pub fn verify_vector_constraints(&self) -> Result<Vec<UniqueConflict>> {
        let mut state = self.write_state()?;
        for (collection, defs) in &state.indexes {
            for def in defs.iter().filter(|def| {
                let name = index_name(def);
                !reads_marker(def) && (!portable_name(&name) || matches!(name.as_str(), "." | ".."))
            }) {
                tracing::warn!(
                    collection,
                    index = index_name(def).escape_debug().to_string(),
                    "legacy index name cannot be imported. Rename it in the snapshot. \
                     On the live store, create and verify an equivalent replacement before dropping \
                     the old index. If they cannot coexist, pause writes through replacement and verification."
                );
            }
            for def in defs.iter().filter(|def| reads_marker(def)) {
                tracing::warn!(
                    collection,
                    index = index_name(def),
                    "index reads `_vector`, which is derived on reads and never stored; it \
                     answers no lookup and holds no constraint, and can be dropped"
                );
            }
        }
        let affected: Vec<(String, IndexDef)> = state
            .indexes
            .iter()
            .flat_map(|(collection, defs)| {
                defs.iter()
                    .filter(|def| def.unique && touches_embedding(def) && !reads_marker(def))
                    .map(move |def| (collection.clone(), def.clone()))
            })
            .collect();
        let mut conflicts = Vec::new();
        for (collection, def) in affected {
            let name = index_name(&def);
            let mut holders: BTreeMap<String, Vec<String>> = BTreeMap::new();
            self.for_each_stored_document(&state, &collection, |key, doc| {
                if let Some(vk) = value_key(&def, doc) {
                    holders.entry(vk).or_default().push(key.to_string());
                }
                Ok(())
            })?;
            let mut entries = HashMap::new();
            let mut shared = HashMap::new();
            for (vk, mut keys) in holders {
                keys.sort();
                entries.insert(vk.clone(), keys[0].clone());
                if keys.len() > 1 {
                    shared.insert(vk, keys.iter().cloned().collect::<BTreeSet<_>>());
                    tracing::warn!(
                        collection,
                        index = name,
                        keys = ?keys,
                        "unique index holds rows with the same value; they were written before \
                         the constraint covered stored vectors and must be resolved by hand"
                    );
                    conflicts.push(UniqueConflict {
                        collection: collection.clone(),
                        index: name.clone(),
                        keys,
                    });
                }
            }
            state
                .unique
                .entry(collection.clone())
                .or_default()
                .insert(name.clone(), entries);
            state
                .shared
                .entry(collection)
                .or_default()
                .insert(name, shared);
        }
        Ok(conflicts)
    }
}

/// Rows of one collection that hold the same value of a unique index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniqueConflict {
    pub collection: String,
    pub index: String,
    pub keys: Vec<String>,
}

/// Whether an index reads `embedding`, which a resident tree holds apart
/// from the stored row.
fn touches_embedding(def: &IndexDef) -> bool {
    def.fields
        .iter()
        .any(|field| field.split('.').next() == Some(super::vectors::EMBEDDING))
}

#[cfg(test)]
#[path = "vector_constraint_tests.rs"]
mod tests;
