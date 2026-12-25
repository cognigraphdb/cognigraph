//! Whether anything that was read has been written since.
//!
//! A [`ReadSet`] notes what somebody reads before a write that depends on all
//! of it. A write made inside [`ReadSet::guard`] is committed only if none of
//! it has changed. The backend decides that under its writer lock, in one step
//! with the commit.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use super::WriteWatch;

/// How many keys of one collection are told apart; after that the whole
/// collection counts as read.
const MOST_KEYS: usize = 10_000;

/// About what a watched collection takes in memory without its name, which is
/// kept three times, and what each key takes.
const COLLECTION_WEIGHT: usize = 640;
const KEY_WEIGHT: usize = 16;

enum Read {
    /// The keys as the watch [marks](WriteWatch::mark) them, so that a long
    /// one takes no more memory than a short one.
    Keys(HashSet<u64>),
    Everything,
}

/// What was read, by collection.
#[derive(Clone, Default)]
pub struct ReadSet(Arc<Mutex<Reads>>);

#[derive(Default)]
struct Reads {
    collections: HashMap<String, (WriteWatch, Read)>,
    weight: usize,
}

tokio::task_local! {
    static GUARD: ReadSet;
}

impl ReadSet {
    fn reads(&self) -> MutexGuard<'_, Reads> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the writes to a collection are being watched. They must be
    /// before any of it is read.
    pub fn watches(&self, collection: &str) -> bool {
        self.reads().collections.contains_key(collection)
    }

    /// Watch a collection. An earlier watch of it stays. From here on it counts
    /// as read whether there is such a collection.
    pub fn watch(&self, collection: &str, watch: WriteWatch) {
        let reads = &mut *self.reads();
        if !reads.collections.contains_key(collection) {
            let nothing = Read::Keys(HashSet::new());
            let name = collection.to_owned();
            reads.collections.insert(name, (watch, nothing));
            reads.weight += COLLECTION_WEIGHT + 3 * collection.len();
        }
    }

    /// About how many bytes of memory it takes.
    pub fn weight(&self) -> u64 {
        self.reads().weight as u64
    }

    /// Note that one document was read, or found missing. The collection is
    /// watched.
    pub fn note_key(&self, collection: &str, key: &str) {
        let reads = &mut *self.reads();
        if let Some((watch, read)) = reads.collections.get_mut(collection)
            && let Read::Keys(keys) = read
        {
            if keys.len() < MOST_KEYS {
                if keys.insert(watch.mark(key)) {
                    reads.weight += KEY_WEIGHT;
                }
            } else {
                reads.weight -= keys.len() * KEY_WEIGHT;
                *read = Read::Everything;
            }
        }
    }

    /// Note a read that any write to the collection could change. The
    /// collection is watched.
    pub fn note_collection(&self, collection: &str) {
        let reads = &mut *self.reads();
        if let Some((_, read)) = reads.collections.get_mut(collection) {
            if let Read::Keys(keys) = read {
                reads.weight -= keys.len() * KEY_WEIGHT;
            }
            *read = Read::Everything;
        }
    }

    /// Whether somebody else has written any of it, or has created or dropped
    /// one of the collections.
    pub fn changed(&self) -> bool {
        let reads = self.reads();
        reads.collections.values().any(|(watch, read)| match read {
            Read::Keys(keys) => {
                watch.all_changed() || keys.iter().any(|key| watch.marked_changed(*key))
            }
            Read::Everything => watch.any_changed(),
        })
    }

    /// Run `write` so that the backend refuses, with a conflict and before it
    /// commits anything, every write if any of this [has
    /// changed](Self::changed).
    pub async fn guard<F: Future>(&self, write: F) -> F::Output {
        GUARD.scope(self.clone(), write).await
    }

    /// Whether the running task may not write to the store of `watches`: it is
    /// inside a guard, and what the guard is about has changed or was read
    /// from another store.
    pub(super) fn refuses(same_store: impl Fn(&WriteWatch) -> bool) -> bool {
        GUARD
            .try_with(|reads| {
                let other_store = |(watch, _): &(WriteWatch, Read)| !same_store(watch);
                reads.changed() || reads.reads().collections.values().any(other_store)
            })
            .unwrap_or(false)
    }
}

#[cfg(test)]
#[path = "read_set_tests.rs"]
mod tests;
