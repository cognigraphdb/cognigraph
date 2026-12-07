//! Per-tenant transition locks.
//!
//! Governed records are scoped by tenant and incarnation, so a governed
//! transition only needs to exclude other transitions of the same tenant.
//! One lock per tenant name keeps one tenant's long reconciliation, ingest
//! or deployment from queueing every other tenant's governed reads and
//! writes. The lock is process-local: CogniGraph does not claim multi-writer
//! coordination.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[cfg(test)]
use tokio::sync::TryLockError;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::panic_boundary::Recover;

/// The guard of one tenant's transition lock.
pub(crate) type TenantTransitionGuard = OwnedMutexGuard<()>;

#[derive(Default)]
pub(crate) struct TenantLocks {
    locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl TenantLocks {
    fn entry(&self, tenant: &str) -> Arc<AsyncMutex<()>> {
        self.locks
            .lock()
            .recover()
            .entry(tenant.to_string())
            .or_default()
            .clone()
    }

    /// Wait for the tenant's transition lock.
    pub(crate) async fn lock(&self, tenant: &str) -> TenantTransitionGuard {
        self.entry(tenant).lock_owned().await
    }

    /// Forget a retired tenant's lock when nobody holds or waits for it; a
    /// same-name tenant created later gets a fresh one.
    pub(crate) fn forget(&self, tenant: &str) {
        let mut locks = self.locks.lock().recover();
        if locks
            .get(tenant)
            .is_some_and(|lock| Arc::strong_count(lock) == 1)
        {
            locks.remove(tenant);
        }
    }
}

#[cfg(test)]
impl TenantLocks {
    /// Take the tenant's transition lock if it is free.
    pub(crate) fn try_lock(&self, tenant: &str) -> Result<TenantTransitionGuard, TryLockError> {
        self.entry(tenant).try_lock_owned()
    }

    pub(crate) fn len(&self) -> usize {
        self.locks.lock().recover().len()
    }
}
