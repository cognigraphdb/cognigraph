//! One build at a time per derivative identity.
//!
//! A lazily built derivative (the text index) is rebuilt by whichever reader
//! first finds it stale. Readers that find it stale together must not all
//! rebuild: a persistent derivative has one directory per identity, and two
//! builds in it delete each other's files. The first reader builds,
//! the rest wait here and then find the result in the cache.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Gate = Arc<Mutex<()>>;

/// Gates exist only while a thread holds or waits for them, so the registry
/// does not grow with the number of identities ever built.
#[derive(Default)]
pub(crate) struct BuildGates {
    gates: Mutex<HashMap<String, Gate>>,
}

impl BuildGates {
    /// Run `work` while no other thread runs work for the same `key`.
    ///
    /// The caller checks its cache again inside `work`: a thread that waited
    /// usually finds the result the previous holder published.
    pub(crate) fn exclusive<T>(&self, key: &str, work: impl FnOnce() -> T) -> T {
        let gate = self.registry().entry(key.to_string()).or_default().clone();
        // Declared before the lock, so it runs after the lock is released.
        let leave = Leave {
            gates: self,
            key,
            gate: Some(gate),
        };
        // The gate guards no data, so a panic in an earlier build leaves
        // nothing inconsistent behind it and must not disable the key.
        let _held = leave
            .gate
            .as_ref()
            .expect("the gate is held until this thread leaves")
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        work()
    }

    /// Run `work` while no other thread runs work for any of `keys`. The gates
    /// are taken in the order of the keys, so that of two callers with the same
    /// keys neither holds what the other waits for.
    pub(crate) fn exclusive_all<T>(&self, keys: &[&str], work: impl FnOnce() -> T) -> T {
        fn enter<T>(gates: &BuildGates, keys: &[&str], work: impl FnOnce() -> T) -> T {
            match keys {
                [] => work(),
                [key, others @ ..] => gates.exclusive(key, || enter(gates, others, work)),
            }
        }
        let mut keys = keys.to_vec();
        keys.sort_unstable();
        keys.dedup();
        enter(self, &keys, work)
    }

    fn registry(&self) -> MutexGuard<'_, HashMap<String, Gate>> {
        self.gates.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn open_gates(&self) -> usize {
        self.registry().len()
    }
}

/// Gives up this thread's hold on a gate and removes the gate from the
/// registry when no other thread holds or waits for it.
struct Leave<'a> {
    gates: &'a BuildGates,
    key: &'a str,
    gate: Option<Gate>,
}

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        let mut registry = self.gates.registry();
        // Threads take and give up their reference only under the registry
        // lock, so the count read here is exact.
        drop(self.gate.take());
        if registry
            .get(self.key)
            .is_some_and(|gate| Arc::strong_count(gate) == 1)
        {
            registry.remove(self.key);
        }
    }
}

#[cfg(test)]
#[path = "build_gate_tests.rs"]
mod tests;
