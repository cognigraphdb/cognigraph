//! Bounds on the open tenant stores: at most `max_open` at once, the least
//! recently used unreferenced store closed to make room, and stores idle for
//! `idle` closed by a periodic sweep. "Unreferenced" means the registry holds
//! the only handle: a store pinned by an admitted request, a spawned task or
//! a worker is never closed under it, so a closed store's file is free to be
//! opened again.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::*;

/// Open-store limits. The default (no cap, no idle closing) keeps every store
/// open, which tests and single-tenant wiring rely on.
#[derive(Debug, Clone, Copy)]
pub struct PoolLimits {
    /// Most stores open at once. A request for another store closes the least
    /// recently used unreferenced one, or is refused when all are in use.
    pub max_open: usize,
    /// Close a store nothing has used for this long (`None`: never).
    pub idle: Option<Duration>,
}

impl Default for PoolLimits {
    fn default() -> Self {
        Self {
            max_open: usize::MAX,
            idle: None,
        }
    }
}

/// An open store, when it was last handed out (milliseconds since the
/// registry was created, for the idle timeout) and the sequence number of
/// that use (for eviction order, which a millisecond clock cannot settle).
pub(super) struct OpenStore {
    pub(super) store: Arc<dyn GraphBackend>,
    last_used: AtomicU64,
    last_use: AtomicU64,
}

impl OpenStore {
    fn unreferenced(&self) -> bool {
        Arc::strong_count(&self.store) == 1
    }

    fn touch(&self, now_ms: u64, sequence: u64) {
        self.last_used.store(now_ms, Ordering::Relaxed);
        self.last_use.fetch_max(sequence, Ordering::Relaxed);
    }
}

impl TenantRegistry {
    pub fn with_limits(mut self, limits: PoolLimits) -> Self {
        self.limits = PoolLimits {
            max_open: limits.max_open.max(1),
            ..limits
        };
        self
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn next_use(&self) -> u64 {
        self.uses.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn store(&self, tenant: &str) -> Result<Arc<dyn GraphBackend>> {
        if let Some(open) = self.stores.read().expect("registry lock").get(tenant) {
            open.touch(self.now_ms(), self.next_use());
            return Ok(open.store.clone());
        }
        let mut stores = self.stores.write().expect("registry lock");
        if let Some(open) = stores.get(tenant) {
            open.touch(self.now_ms(), self.next_use());
            return Ok(open.store.clone());
        }
        while stores.len() >= self.limits.max_open {
            let oldest = stores
                .iter()
                .filter(|(_, open)| open.unreferenced())
                .min_by_key(|(_, open)| open.last_use.load(Ordering::Relaxed))
                .map(|(name, _)| name.clone());
            let Some(oldest) = oldest else {
                return Err(CogniGraphError::CapacityExceeded(format!(
                    "all {} open tenant stores are in use; retry shortly or raise COGNIGRAPH_MAX_OPEN_TENANT_STORES",
                    self.limits.max_open
                )));
            };
            stores.remove(&oldest);
            self.caches.write().expect("registry lock").remove(&oldest);
        }
        let store = (self.factory)(tenant)?;
        stores.insert(
            tenant.to_string(),
            OpenStore {
                store: store.clone(),
                last_used: AtomicU64::new(self.now_ms()),
                last_use: AtomicU64::new(self.next_use()),
            },
        );
        Ok(store)
    }

    /// Close every unreferenced store unused for the idle period, with its
    /// query cache. Returns the closed tenants, in name order.
    pub fn evict_idle(&self) -> Vec<String> {
        let Some(idle) = self.limits.idle else {
            return Vec::new();
        };
        let now = self.now_ms();
        let idle_ms = idle.as_millis() as u64;
        let mut stores = self.stores.write().expect("registry lock");
        let mut closed: Vec<String> = stores
            .iter()
            .filter(|(_, open)| {
                open.unreferenced()
                    && now.saturating_sub(open.last_used.load(Ordering::Relaxed)) >= idle_ms
            })
            .map(|(name, _)| name.clone())
            .collect();
        closed.sort();
        let mut caches = self.caches.write().expect("registry lock");
        for name in &closed {
            stores.remove(name);
            caches.remove(name);
        }
        closed
    }

    /// How often the idle sweep should run: a quarter of the idle period,
    /// between one second and one minute.
    pub fn sweep_interval(&self) -> Option<Duration> {
        self.limits
            .idle
            .map(|idle| (idle / 4).clamp(Duration::from_secs(1), Duration::from_secs(60)))
    }

    /// Tenants with a query cache.
    #[cfg(test)]
    pub fn open_caches(&self) -> Vec<String> {
        self.caches
            .read()
            .expect("registry lock")
            .keys()
            .cloned()
            .collect()
    }
}

pub(super) fn new_clock() -> Instant {
    Instant::now()
}
