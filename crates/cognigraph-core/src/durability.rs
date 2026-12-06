//! Group commit for a statement that writes many rows.
//!
//! Inside [`with_deferred_durability`], a backend may commit each write
//! without making it durable at once: every write is still its own
//! transaction, applied and visible when it returns, so a statement that
//! fails part-way keeps the rows before the failing one and a later row reads
//! what an earlier one wrote. When the work ends, failed or not, every store
//! that deferred a commit is made durable once. A process that stops before
//! then loses the deferred writes together, back to the last durable commit;
//! the statement had not answered yet.
//!
//! The scope is per task. Writes made on another task commit as usual.

use std::future::Future;
use std::sync::{Arc, Mutex};

use crate::error::Result;

/// A store that can make its deferred commits durable.
pub trait DurableSync: Send + Sync {
    /// Make every commit this store deferred durable.
    fn make_durable(&self) -> Result<()>;
}

#[derive(Default)]
struct Deferred {
    /// Stores with a deferred commit, each once, keyed by identity.
    stores: Mutex<Vec<(usize, Arc<dyn DurableSync>)>>,
}

tokio::task_local! {
    static DEFERRED: Deferred;
}

/// Whether the current task runs inside [`with_deferred_durability`], so a
/// backend may commit without making the write durable.
pub fn durability_deferred() -> bool {
    DEFERRED.try_with(|_| ()).is_ok()
}

/// Record that the store identified by `id` committed without making the
/// write durable; `store` is built and kept the first time only. Outside a
/// deferred scope this does nothing and returns false, and the caller must
/// commit durably.
pub fn defer_commit(id: usize, store: impl FnOnce() -> Arc<dyn DurableSync>) -> bool {
    DEFERRED
        .try_with(|deferred| {
            let mut stores = deferred
                .stores
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !stores.iter().any(|(known, _)| *known == id) {
                stores.push((id, store()));
            }
        })
        .is_ok()
}

/// Run `work` with deferred durability, then make every deferred commit
/// durable, whether `work` succeeded or not. Returns the work's output and
/// the result of making it durable; the first store that fails stops the
/// rest. Nested calls join the outer scope, which makes the commits durable.
pub async fn with_deferred_durability<F: Future>(work: F) -> (F::Output, Result<()>) {
    if durability_deferred() {
        return (work.await, Ok(()));
    }
    DEFERRED
        .scope(Deferred::default(), async move {
            let output = work.await;
            let stores = DEFERRED.with(|deferred| {
                std::mem::take(
                    &mut *deferred
                        .stores
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()),
                )
            });
            let durable = stores
                .iter()
                .try_for_each(|(_, store)| store.make_durable());
            (output, durable)
        })
        .await
}

#[cfg(test)]
#[path = "durability_tests.rs"]
mod tests;
