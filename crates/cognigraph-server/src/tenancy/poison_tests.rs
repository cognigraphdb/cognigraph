//! A panic while the registry's locks are held does not stop the registry:
//! the store factory panics for one tenant under the stores write lock, a
//! panic poisons the caches lock, and every other tenant is still opened,
//! cached, listed, evicted to make room, retired and closed when idle.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;

use super::{PoolLimits, TenantRegistry};

fn registry() -> TenantRegistry {
    TenantRegistry::new(
        Box::new(|tenant| {
            if tenant == "boom" {
                panic!("the store factory failed for {tenant}");
            }
            Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)
        }),
        Some(cognigraph_cache::CacheConfig::default()),
    )
    .with_limits(PoolLimits {
        max_open: 2,
        idle: Some(Duration::ZERO),
    })
}

fn open(registry: &TenantRegistry) -> Vec<String> {
    let mut names = registry.open_tenants();
    names.sort();
    names
}

#[test]
fn a_panic_under_the_registry_locks_leaves_other_tenants_served() {
    let registry = registry();
    registry.store("acme").unwrap();
    assert!(registry.cache("acme").is_some());
    let crashed = catch_unwind(AssertUnwindSafe(|| registry.store("boom")));
    assert!(crashed.is_err());
    assert!(registry.stores.is_poisoned());
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _held = registry.caches.write().unwrap();
        panic!("poison the caches lock");
    }));
    assert!(registry.caches.is_poisoned());

    // Already open, cached, newly opened: all still answer.
    registry.store("acme").unwrap();
    assert!(registry.cache("acme").is_some());
    registry.store("beta").unwrap();
    assert!(registry.cache("beta").is_some());
    assert_eq!(open(&registry), ["acme", "beta"]);
    // A third store evicts the least recently used one with its cache.
    registry.store("gamma").unwrap();
    assert_eq!(open(&registry), ["beta", "gamma"]);
    assert_eq!(registry.open_caches(), ["beta"]);
    assert_eq!(registry.retire_store("beta").unwrap(), Vec::<String>::new());
    assert_eq!(registry.open_caches(), Vec::<String>::new());
    assert_eq!(open(&registry), ["gamma"]);
    assert_eq!(registry.evict_idle(), ["gamma"]);
    assert!(open(&registry).is_empty());
}
