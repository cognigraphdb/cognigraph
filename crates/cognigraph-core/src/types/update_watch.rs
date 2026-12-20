//! Short-lived per-key revisions for work performed outside a transaction.
//! The backend serializes registration with publication and verifies the
//! watch under its writer lock. No document bodies or durable metadata.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::{CogniGraphError, Result};

#[derive(Default)]
struct Entry {
    readers: usize,
    revision: u64,
}

type Registry = HashMap<String, HashMap<String, Entry>>;

#[derive(Default)]
pub struct UpdateWatches(Arc<Mutex<Registry>>);

/// A single-use observation. Dropping it also handles request cancellation.
pub struct UpdateWatch {
    registry: Arc<Mutex<Registry>>,
    collection: String,
    keys: Vec<String>,
    revisions: Vec<u64>,
}

impl UpdateWatch {
    pub fn collection(&self) -> &str {
        &self.collection
    }
    pub fn keys(&self) -> &[String] {
        &self.keys
    }
}

impl Drop for UpdateWatch {
    fn drop(&mut self) {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rows) = registry.get_mut(&self.collection) {
            for key in &self.keys {
                if let Some(entry) = rows.get_mut(key) {
                    entry.readers -= 1;
                    if entry.readers == 0 {
                        rows.remove(key);
                    }
                }
            }
            if rows.is_empty() {
                registry.remove(&self.collection);
            }
        }
    }
}

impl UpdateWatches {
    /// Register all keys at one publication boundary, retaining input order.
    pub fn start(&self, collection: &str, keys: Vec<String>) -> UpdateWatch {
        let mut registry = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let rows = registry.entry(collection.to_owned()).or_default();
        let revisions = keys
            .iter()
            .map(|key| {
                let entry = rows.entry(key.clone()).or_default();
                entry.readers += 1;
                entry.revision
            })
            .collect();
        UpdateWatch {
            registry: self.0.clone(),
            collection: collection.to_owned(),
            keys,
            revisions,
        }
    }

    /// Publish committed changes only. A dropped collection invalidates every key.
    pub fn invalidate<'a>(&self, changes: impl Iterator<Item = (&'a str, Option<&'a str>)>) {
        let mut registry = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if registry.is_empty() {
            return;
        }
        for (collection, key) in changes {
            let Some(rows) = registry.get_mut(collection) else {
                continue;
            };
            if let Some(key) = key {
                if let Some(entry) = rows.get_mut(key) {
                    entry.revision += 1;
                }
            } else {
                for entry in rows.values_mut() {
                    entry.revision += 1;
                }
            }
        }
    }

    /// Verify the original store as well as each version before planning any writes.
    pub fn check(&self, watch: &UpdateWatch) -> Result<()> {
        if !Arc::ptr_eq(&self.0, &watch.registry) {
            return Err(CogniGraphError::DocumentConflict(
                "document store changed".into(),
            ));
        }
        let registry = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let rows = registry.get(&watch.collection);
        for (key, &revision) in watch.keys.iter().zip(&watch.revisions) {
            if rows
                .and_then(|rows| rows.get(key))
                .map(|entry| entry.revision)
                != Some(revision)
            {
                return Err(CogniGraphError::DocumentConflict(format!(
                    "{}/{key} changed during update",
                    watch.collection
                )));
            }
        }
        Ok(())
    }
}

#[test]
fn dropped_and_overlapping_watches_release_their_keys() {
    let registry = UpdateWatches::default();
    let first = registry.start("notes", vec!["a".into(), "a".into()]);
    let second = registry.start("notes", vec!["a".into()]);
    registry.invalidate(std::iter::once(("notes", Some("a"))));
    drop(first);
    assert!(registry.check(&second).is_err());
    let third = registry.start("notes", vec!["a".into()]);
    drop(second);
    registry.check(&third).unwrap();
    assert!(UpdateWatches::default().check(&third).is_err());
    registry.invalidate(std::iter::once(("notes", None)));
    assert!(registry.check(&third).is_err());
    drop(third);
    assert!(registry.0.lock().unwrap().is_empty());
}
