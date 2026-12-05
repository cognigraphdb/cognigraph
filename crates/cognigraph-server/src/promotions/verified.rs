//! Signed governance payloads already verified in this process.
//!
//! Stored governance records are immutable, and their validators are pure
//! functions of the stored record, its scope and the authority records they
//! read (a key record, the trust root). A verification is identified by a
//! fingerprint over all of those, streamed through SHA-256 from their plain
//! serialization: no value tree, no Unicode normalisation, no canonical
//! form. A stored record that changes, or an authority record that changes,
//! gives another fingerprint and is verified afresh, so tampering still
//! fails closed. The set is bounded; the oldest entries are forgotten first.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::sync::Mutex;

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::*;

/// Verifications remembered per process.
pub(crate) const VERIFIED_PAYLOAD_CAPACITY: usize = 4096;

/// What one verification read: a record kind, its scope, and every record
/// the validator's answer depends on, in a fixed order.
pub(crate) struct Fingerprint(Sha256);

impl Fingerprint {
    pub(crate) fn new(kind: &str, tenant: &str, incarnation: &str) -> Self {
        let mut hasher = Sha256::new();
        for part in [kind, tenant, incarnation] {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part.as_bytes());
        }
        Self(hasher)
    }

    /// Add one input. The 0xFF separator never occurs in JSON text, so
    /// inputs cannot run into each other.
    pub(crate) fn with<T: Serialize + ?Sized>(
        mut self,
        value: &T,
    ) -> Result<Self, CogniGraphError> {
        serde_json::to_writer(HashWriter(&mut self.0), value)?;
        self.0.update([0xFF]);
        Ok(self)
    }

    fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

struct HashWriter<'h>(&'h mut Sha256);

impl Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Fingerprints of verifications that passed.
#[derive(Default)]
pub(crate) struct VerifiedPayloads {
    inner: Mutex<Remembered<[u8; 32]>>,
}

impl VerifiedPayloads {
    /// Run `validate` unless this exact verification already passed here.
    pub(crate) fn verify_once<E>(
        &self,
        fingerprint: Fingerprint,
        validate: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        let id = fingerprint.finish();
        if self.lock().contains(&id) {
            return Ok(());
        }
        validate()?;
        let _ = self.lock().insert(id);
        Ok(())
    }

    /// Record a verification that passed by construction: the caller built
    /// every input it reads from inputs it has just checked.
    pub(crate) fn remember(&self, fingerprint: Fingerprint) {
        let _ = self.lock().insert(fingerprint.finish());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Remembered<[u8; 32]>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A bounded set that forgets its oldest entries first.
pub(crate) struct Remembered<T> {
    set: HashSet<T>,
    order: VecDeque<T>,
    capacity: usize,
}

impl<T> Default for Remembered<T> {
    fn default() -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
            capacity: VERIFIED_PAYLOAD_CAPACITY,
        }
    }
}

impl<T: std::hash::Hash + Eq + Clone> Remembered<T> {
    #[cfg(test)]
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity,
            ..Self::default()
        }
    }

    pub(crate) fn contains(&self, item: &T) -> bool {
        self.set.contains(item)
    }

    /// Remember `item`; returns the entries forgotten to make room.
    pub(crate) fn insert(&mut self, item: T) -> Vec<T> {
        let mut forgotten = Vec::new();
        if !self.set.insert(item.clone()) {
            return forgotten;
        }
        self.order.push_back(item);
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.set.remove(&oldest);
                forgotten.push(oldest);
            }
        }
        forgotten
    }
}

/// Canonical sizes of payloads verified in this process, by record key and
/// the payload digest the record names: what a tenant's storage accounting
/// reads instead of measuring each stored payload again.
#[derive(Default)]
pub(crate) struct VerifiedSizes {
    keys: Remembered<String>,
    sizes: HashMap<String, (String, usize)>,
}

impl VerifiedSizes {
    pub(crate) fn remember(&mut self, key: &str, digest: &str, size_bytes: usize) {
        for forgotten in self.keys.insert(key.to_string()) {
            self.sizes.remove(&forgotten);
        }
        if self.keys.contains(&key.to_string()) {
            self.sizes
                .insert(key.to_string(), (digest.to_string(), size_bytes));
        }
    }

    /// The size verified for `key`, if the record still names `digest`.
    pub(crate) fn size(&self, key: &str, digest: &str) -> Option<usize> {
        self.sizes
            .get(key)
            .filter(|(verified, _)| verified == digest)
            .map(|(_, size_bytes)| *size_bytes)
    }
}

#[cfg(test)]
#[path = "verified_tests.rs"]
mod tests;
