//! Saving text index copies for warm starts, off the search path.
//!
//! A search builds its text index in RAM and answers. In a persistent store
//! it then queues a save: a background thread writes a complete copy of the
//! index into `<index directory>.tmp`, and puts it in place, holding the
//! index's build gate, only if the cache still holds that same index. A
//! save overtaken by a newer build of the same index, by an eviction or by
//! a dropped collection is discarded, and so is a save that fails; a search
//! never waits for one and never fails because of one. A later save for the
//! same index replaces one still queued. Dropping the backend waits for the
//! queued saves, so a clean close leaves the copies a restart opens.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};

use super::lifecycle::{CachedText, remove};
use crate::build_gate::BuildGates;
use crate::text_index::TextIndex;

/// The text index cache shared with the save threads.
pub(super) type TextIndexCache = Arc<RwLock<HashMap<String, CachedText>>>;

struct Job {
    index: Arc<TextIndex>,
    dir: PathBuf,
    identity: String,
    cache: TextIndexCache,
    gates: Arc<BuildGates>,
}

#[derive(Default)]
struct Queue {
    /// The newest save asked for, per index key.
    pending: HashMap<String, Job>,
    /// Keys a save thread is working on.
    running: HashSet<String>,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    idle: Condvar,
    #[cfg(test)]
    pause: Mutex<Option<super::paged_tests::Pause>>,
}

#[derive(Default)]
pub(super) struct TextIndexSaves(Arc<Shared>);

/// Where a copy of the index directory `dir` is written before it is put in
/// place.
pub(super) fn copy_path(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    dir.with_file_name(name)
}

impl TextIndexSaves {
    /// Save `index`, cached under `key`, into `dir` once no search waits for
    /// it.
    pub(super) fn queue(
        &self,
        key: &str,
        index: Arc<TextIndex>,
        dir: PathBuf,
        cache: TextIndexCache,
        gates: Arc<BuildGates>,
    ) {
        let job = Job {
            index,
            dir,
            identity: key.to_owned(),
            cache,
            gates,
        };
        let Ok(mut queue) = self.0.queue.lock() else {
            return;
        };
        queue.pending.insert(key.to_owned(), job);
        if !queue.running.insert(key.to_owned()) {
            return;
        }
        let shared = self.0.clone();
        let thread_key = key.to_owned();
        let spawned = std::thread::Builder::new()
            .name("text-index-save".into())
            .spawn(move || shared.run(&thread_key));
        if let Err(error) = spawned {
            queue.running.remove(key);
            queue.pending.remove(key);
            tracing::warn!(%error, "text index copy not saved: no thread");
        }
    }

    /// Wait until no save is queued or running.
    pub(super) fn flush(&self) {
        let Ok(mut queue) = self.0.queue.lock() else {
            return;
        };
        while !queue.running.is_empty() {
            queue = match self.0.idle.wait(queue) {
                Ok(queue) => queue,
                Err(_) => return,
            };
        }
    }

    /// Tests: wait up to `timeout` for the queued and running saves; false
    /// when some are still running.
    #[cfg(test)]
    pub(super) fn flush_within(&self, timeout: std::time::Duration) -> bool {
        let queue = self.0.queue.lock().unwrap();
        let (_queue, waited) = self
            .0
            .idle
            .wait_timeout_while(queue, timeout, |queue| !queue.running.is_empty())
            .unwrap();
        !waited.timed_out()
    }

    /// Tests: hold the next save after its copy is written, before it is
    /// put in place.
    #[cfg(test)]
    pub(super) fn pause(&self, pause: super::paged_tests::Pause) {
        *self.0.pause.lock().unwrap() = Some(pause);
    }
}

impl Drop for TextIndexSaves {
    fn drop(&mut self) {
        self.flush();
    }
}

impl Job {
    /// Whether the cache still holds this job's index under `key`.
    fn is_cached(&self, key: &str) -> bool {
        self.cache.read().is_ok_and(|cache| {
            cache
                .get(key)
                .is_some_and(|cached| Arc::ptr_eq(&cached.index, &self.index))
        })
    }
}

impl Shared {
    fn run(&self, key: &str) {
        loop {
            let job = {
                let Ok(mut queue) = self.queue.lock() else {
                    return;
                };
                match queue.pending.remove(key) {
                    Some(job) => job,
                    None => {
                        queue.running.remove(key);
                        self.idle.notify_all();
                        return;
                    }
                }
            };
            // A panic in one save must not end the thread: the key would stay
            // running, so `flush` and every later save for it would wait
            // forever. The half-written copy is removed by the next save or
            // when the store opens.
            let saved =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.save(key, job)));
            if saved.is_err() {
                tracing::warn!(key, "text index copy not saved: the save panicked");
            }
        }
    }

    fn save(&self, key: &str, job: Job) {
        // Not worth writing if already overtaken; checked again, under the
        // gate, before the copy is put in place.
        if !job.is_cached(key) {
            return;
        }
        let copy = copy_path(&job.dir);
        remove(&copy);
        match job.index.save(&copy, &job.identity) {
            Ok(true) => {}
            Ok(false) => {
                remove(&copy);
                return;
            }
            Err(error) => {
                tracing::warn!(path = %copy.display(), %error, "text index copy not saved");
                remove(&copy);
                return;
            }
        }
        #[cfg(test)]
        self.pause_test();
        job.gates.exclusive(key, || {
            if !job.is_cached(key) {
                remove(&copy);
                return;
            }
            remove(&job.dir);
            if let Err(error) = std::fs::rename(&copy, &job.dir) {
                tracing::warn!(path = %job.dir.display(), %error, "text index copy not put in place");
                remove(&copy);
            }
        });
    }

    #[cfg(test)]
    fn pause_test(&self) {
        let pause = self.pause.lock().unwrap().take();
        if let Some(pause) = pause {
            pause.arrived.send(()).unwrap();
            pause
                .resume
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("test did not release the held save");
        }
    }
}
