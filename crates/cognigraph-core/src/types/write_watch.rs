//! Whether a document was written after somebody read it.
//!
//! A [`WriteWatch`] is started before a statement reads a collection and notes
//! which of its documents others write from then on. A write made inside
//! [`WriteWatch::guard`] is committed only if its document is not among them.
//! The backend decides that under its writer lock, in one step with the
//! commit, so nothing can come in between.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex, MutexGuard};

use super::ReadSet;
use crate::{CogniGraphError, Result};

/// How many keys one watch tells apart, at most 4 MiB of hashes. After that
/// it takes every document for a written one.
const MOST_KEYS: usize = 1 << 18;

enum Written {
    /// The hashes of the keys. Two keys with one hash cost a needless retry.
    Keys(HashSet<u64>),
    Everything,
}

struct Observer {
    collection: String,
    /// The same for every watch of one statement: none notes its writes.
    writer: Arc<()>,
    written: Mutex<Written>,
}

impl Observer {
    fn written(&self) -> MutexGuard<'_, Written> {
        self.written.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn note(&self, key: Option<u64>) {
        let mut written = self.written();
        if let Written::Keys(keys) = &mut *written {
            match key {
                Some(key) if keys.len() < MOST_KEYS => {
                    keys.insert(key);
                }
                _ => *written = Written::Everything,
            }
        }
    }
}

#[derive(Default)]
struct Registry {
    hasher: RandomState,
    observers: Mutex<HashMap<String, Vec<Arc<Observer>>>>,
}

impl Registry {
    fn observers(&self) -> MutexGuard<'_, HashMap<String, Vec<Arc<Observer>>>> {
        self.observers.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Clone)]
struct Watching {
    registry: Arc<Registry>,
    observer: Arc<Observer>,
}

impl Watching {
    fn changed(&self, key: &str) -> bool {
        match &*self.observer.written() {
            // Mostly nobody else has written anything.
            Written::Keys(keys) if keys.is_empty() => false,
            Written::Keys(keys) => keys.contains(&self.registry.hasher.hash_one(key)),
            Written::Everything => true,
        }
    }

    fn marked_changed(&self, mark: u64) -> bool {
        match &*self.observer.written() {
            Written::Keys(keys) => keys.contains(&mark),
            Written::Everything => true,
        }
    }

    fn any_changed(&self) -> bool {
        match &*self.observer.written() {
            Written::Keys(keys) => !keys.is_empty(),
            Written::Everything => true,
        }
    }
}

tokio::task_local! {
    static GUARD: Watching;
}

/// What others write to one collection, from the start until it is dropped.
pub struct WriteWatch(Watching);

impl WriteWatch {
    /// Whether somebody else has written, or deleted, this document.
    pub fn changed(&self, key: &str) -> bool {
        self.0.changed(key)
    }

    /// Whether somebody else has written, or deleted, any document of the
    /// collection.
    pub fn any_changed(&self) -> bool {
        self.0.any_changed()
    }

    /// Whether every document counts as changed: somebody else has created or
    /// dropped the collection, or written more of it than is told apart.
    pub(super) fn all_changed(&self) -> bool {
        matches!(*self.0.observer.written(), Written::Everything)
    }

    /// A number that stands for a key in [`Self::marked_changed`].
    pub(super) fn mark(&self, key: &str) -> u64 {
        self.0.registry.hasher.hash_one(key)
    }

    /// [`Self::changed`] for the key with this [mark](Self::mark).
    pub(super) fn marked_changed(&self, mark: u64) -> bool {
        self.0.marked_changed(mark)
    }

    /// Run `write` so that the backend refuses, with a conflict and before
    /// it commits anything, to write a document of the collection that
    /// [has changed](Self::changed). This watch does not note the write; nor
    /// does another one that was started inside a guard of this one.
    pub async fn guard<F: Future>(&self, write: F) -> F::Output {
        GUARD.scope(self.0.clone(), write).await
    }
}

impl Drop for WriteWatch {
    fn drop(&mut self) {
        let Watching { registry, observer } = &self.0;
        let mut observers = registry.observers();
        if let Some(watching) = observers.get_mut(&observer.collection) {
            watching.retain(|other| !Arc::ptr_eq(other, observer));
            if watching.is_empty() {
                observers.remove(&observer.collection);
            }
        }
    }
}

/// The watches of one store.
#[derive(Default)]
pub struct WriteWatches(Arc<Registry>);

impl WriteWatches {
    /// Start a watch. Call it so that no commit falls between its note and
    /// the moment readers see it: under the lock that publishes them.
    pub fn start(&self, collection: &str) -> WriteWatch {
        let observer = Arc::new(Observer {
            collection: collection.to_owned(),
            writer: GUARD
                .try_with(|guard| guard.observer.writer.clone())
                .unwrap_or_default(),
            written: Mutex::new(Written::Keys(HashSet::new())),
        });
        self.0
            .observers()
            .entry(collection.to_owned())
            .or_default()
            .push(observer.clone());
        WriteWatch(Watching {
            registry: self.0.clone(),
            observer,
        })
    }

    /// Refuse the documents about to be written if the task runs inside a
    /// [guard](WriteWatch::guard) and one of them has changed, or inside a
    /// [guard of what was read](ReadSet::guard) and any of that has. Call it
    /// under the writer lock, before the commit.
    pub fn check<'a>(&self, mut writes: impl Iterator<Item = (&'a str, &'a str)>) -> Result<()> {
        if ReadSet::refuses(|watch| Arc::ptr_eq(&self.0, &watch.0.registry)) {
            return Err(CogniGraphError::DocumentConflict(
                "what these writes were computed from has changed since it was read".into(),
            ));
        }
        GUARD
            .try_with(|guard| {
                let refused = writes.find(|(collection, key)| {
                    if *collection != guard.observer.collection {
                        return false;
                    }
                    if !Arc::ptr_eq(&self.0, &guard.registry) {
                        // Another store than the one that was read.
                        guard.observer.note(None);
                    }
                    guard.changed(key)
                });
                match refused {
                    Some((collection, key)) => Err(CogniGraphError::DocumentConflict(format!(
                        "{collection}/{key} changed since it was read"
                    ))),
                    None => Ok(()),
                }
            })
            .unwrap_or(Ok(()))
    }

    /// Note committed writes. No key is the whole collection, which has been
    /// created or dropped. Call it before readers can see them.
    pub fn note<'a>(&self, writes: impl Iterator<Item = (&'a str, Option<&'a str>)>) {
        let observers = self.0.observers();
        if observers.is_empty() {
            return;
        }
        let writer = GUARD.try_with(|guard| guard.observer.writer.clone()).ok();
        for (collection, key) in writes {
            let Some(watching) = observers.get(collection) else {
                continue;
            };
            let mut others = watching
                .iter()
                .filter(|observer| {
                    !writer
                        .as_ref()
                        .is_some_and(|own| Arc::ptr_eq(own, &observer.writer))
                })
                .peekable();
            if others.peek().is_some() {
                let key = key.map(|key| self.0.hasher.hash_one(key));
                others.for_each(|observer| observer.note(key));
            }
        }
    }
}

#[cfg(test)]
#[path = "write_watch_tests.rs"]
mod tests;
