//! The tenant registry keeps at most `max_open` stores open, evicts the least
//! recently used unreferenced store to make room, refuses when every open
//! store is in use, and closes stores that have been idle for `idle`.
//! A store still referenced by a request or a worker is never closed.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;

use super::{PoolLimits, TenantRegistry, safe_tenant_file};

fn counting_registry(limits: PoolLimits) -> (Arc<TenantRegistry>, Arc<AtomicUsize>) {
    let opened = Arc::new(AtomicUsize::new(0));
    let counter = opened.clone();
    let registry = TenantRegistry::new(
        Box::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)
        }),
        Some(cognigraph_cache::CacheConfig::default()),
    )
    .with_limits(limits);
    (Arc::new(registry), opened)
}

fn open(registry: &TenantRegistry) -> Vec<String> {
    let mut names = registry.open_tenants();
    names.sort();
    names
}

#[test]
fn a_full_registry_evicts_an_unused_store_and_refuses_when_all_are_in_use() {
    let (registry, opened) = counting_registry(PoolLimits {
        max_open: 2,
        idle: None,
    });
    let a = registry.store("a").unwrap();
    let b = registry.store("b").unwrap();
    let refused = registry.store("c").err().expect("both stores are in use");
    assert!(
        matches!(&refused, CogniGraphError::CapacityExceeded(message)
            if message.contains("COGNIGRAPH_MAX_OPEN_TENANT_STORES")),
        "{refused}"
    );
    assert_eq!(opened.load(Ordering::SeqCst), 2, "nothing opened for c");
    assert_eq!(open(&registry), ["a", "b"]);

    drop(a);
    let _c = registry.store("c").unwrap();
    assert_eq!(open(&registry), ["b", "c"]);
    assert_eq!(opened.load(Ordering::SeqCst), 3);
    drop(b);
}

#[test]
fn the_least_recently_used_store_makes_room() {
    let (registry, opened) = counting_registry(PoolLimits {
        max_open: 2,
        idle: None,
    });
    drop(registry.store("a").unwrap());
    std::thread::sleep(Duration::from_millis(5));
    drop(registry.store("b").unwrap());
    std::thread::sleep(Duration::from_millis(5));
    // Using `a` again makes `b` the least recently used.
    drop(registry.store("a").unwrap());
    assert_eq!(opened.load(Ordering::SeqCst), 2, "a was still open");
    drop(registry.store("c").unwrap());
    assert_eq!(open(&registry), ["a", "c"]);
    // `b` reopens on its next use, making room again.
    drop(registry.store("b").unwrap());
    assert_eq!(open(&registry), ["b", "c"]);
    assert_eq!(opened.load(Ordering::SeqCst), 4);
}

/// Uses within one clock tick still keep their order: eviction follows the
/// sequence of uses, not a timestamp that can tie.
#[test]
fn uses_within_one_millisecond_keep_their_order() {
    for _ in 0..20 {
        let (registry, _) = counting_registry(PoolLimits {
            max_open: 3,
            idle: None,
        });
        for tenant in ["a", "b", "c", "a", "c"] {
            drop(registry.store(tenant).unwrap());
        }
        // `b` is the least recently used, then `a`.
        drop(registry.store("d").unwrap());
        assert_eq!(open(&registry), ["a", "c", "d"]);
        drop(registry.store("e").unwrap());
        assert_eq!(open(&registry), ["c", "d", "e"]);
    }
}

#[test]
fn idle_stores_close_but_stores_in_use_stay_open() {
    let (registry, _) = counting_registry(PoolLimits {
        max_open: 10,
        idle: Some(Duration::ZERO),
    });
    drop(registry.store("idle").unwrap());
    let held = registry.store("held").unwrap();
    assert!(registry.cache("idle").is_some());
    assert_eq!(registry.evict_idle(), ["idle"]);
    assert_eq!(open(&registry), ["held"]);
    assert!(
        !registry.open_caches().contains(&"idle".to_string()),
        "the idle tenant's query cache goes with its store"
    );
    drop(held);
    assert_eq!(registry.evict_idle(), ["held"]);
    assert!(open(&registry).is_empty());
}

#[test]
fn a_recently_used_store_is_not_idle_and_no_limits_means_no_eviction() {
    let (registry, _) = counting_registry(PoolLimits {
        max_open: 10,
        idle: Some(Duration::from_secs(3600)),
    });
    drop(registry.store("a").unwrap());
    assert!(registry.evict_idle().is_empty());
    assert_eq!(open(&registry), ["a"]);

    let (unlimited, _) = counting_registry(PoolLimits::default());
    for i in 0..50 {
        drop(unlimited.store(&format!("t{i}")).unwrap());
    }
    assert!(unlimited.evict_idle().is_empty());
    assert_eq!(unlimited.open_tenants().len(), 50);
}

#[tokio::test]
async fn an_evicted_store_file_closes_and_reopens_with_its_data() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_path_buf();
    let factory_dir = dir.clone();
    let registry = TenantRegistry::new(
        Box::new(move |tenant| {
            let path = factory_dir.join(safe_tenant_file(tenant)?);
            Ok(
                Arc::new(NativeBackend::open(path.to_string_lossy().as_ref())?)
                    as Arc<dyn GraphBackend>,
            )
        }),
        None,
    )
    .with_limits(PoolLimits {
        max_open: 1,
        idle: Some(Duration::ZERO),
    });
    for round in 0..3 {
        for tenant in ["acme", "bravo"] {
            let store = registry.store(tenant).unwrap();
            store
                .create_document(
                    "notes",
                    serde_json::json!({"_key": format!("r{round}"), "tenant": tenant}),
                )
                .await
                .unwrap();
            assert_eq!(
                store
                    .list_documents("notes", None, None)
                    .await
                    .unwrap()
                    .len(),
                round + 1,
                "{tenant} round {round}"
            );
        }
    }
    assert_eq!(open(&registry), ["bravo"]);
    assert_eq!(registry.evict_idle(), ["bravo"]);
    // The file is closed: opening it directly succeeds.
    drop(NativeBackend::open(dir.join("bravo.redb").to_string_lossy().as_ref()).unwrap());
}
