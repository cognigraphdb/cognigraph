//! Open tenant stores and their caches are bounded by process-wide settings.

use cognigraph_core::settings::Settings;

use super::Config;

fn load(pairs: &[(&str, &str)]) -> Config {
    Config::from_settings(Settings::from_pairs(pairs)).unwrap()
}

#[test]
fn the_defaults_bound_open_stores_and_caches() {
    let config = load(&[]);
    assert_eq!(config.max_open_tenant_stores, 64);
    assert_eq!(config.tenant_store_idle_secs, 300);
    assert_eq!(config.page_cache_bytes, 1_073_741_824);
    let share = config.tenant_store_share();
    assert_eq!(share.document_cache_bytes, 268_435_456 / 64);
    assert_eq!(share.page_cache_bytes, 1_073_741_824 / 64);
    assert_eq!(share.query_cache_entries, 1000 / 64);
    assert_eq!(share.query_cache_bytes, 134_217_728 / 64);
}

#[test]
fn the_shares_never_add_up_to_more_than_the_budget() {
    for (max_open, cache, page, entries, result_bytes) in [
        ("1", "1000", "1000", "10", "1000"),
        ("3", "1000", "1000", "10", "1000"),
        ("7", "100", "1", "1", "1"),
        ("1000", "268435456", "1073741824", "5", "134217728"),
    ] {
        let config = load(&[
            ("COGNIGRAPH_MAX_OPEN_TENANT_STORES", max_open),
            ("COGNIGRAPH_CACHE_BYTES", cache),
            ("COGNIGRAPH_PAGE_CACHE_BYTES", page),
            ("COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES", entries),
            ("COGNIGRAPH_QUERY_CACHE_MAX_BYTES", result_bytes),
        ]);
        let share = config.tenant_store_share();
        let stores = config.max_open_tenant_stores;
        assert!(share.document_cache_bytes * stores <= config.cache_bytes);
        assert!(share.page_cache_bytes * stores <= config.page_cache_bytes);
        // A query cache holds at least one entry; past that, the same rule.
        assert!(
            share.query_cache_entries == 1
                || share.query_cache_entries * stores <= config.query_cache.max_entries
        );
        // A result cache keeps a budget of at least one byte (nothing fits).
        assert!(
            share.query_cache_bytes == 1
                || share.query_cache_bytes * stores <= config.query_cache.max_bytes
        );
    }
}

#[test]
fn settings_are_read_and_invalid_ones_are_refused_by_name() {
    let config = load(&[
        ("COGNIGRAPH_MAX_OPEN_TENANT_STORES", "8"),
        ("COGNIGRAPH_TENANT_STORE_IDLE_SECS", "0"),
        ("COGNIGRAPH_PAGE_CACHE_BYTES", "4096"),
    ]);
    assert_eq!(config.max_open_tenant_stores, 8);
    assert_eq!(config.tenant_store_idle_secs, 0);
    assert_eq!(config.page_cache_bytes, 4096);
    for (name, value) in [
        ("COGNIGRAPH_MAX_OPEN_TENANT_STORES", "0"),
        ("COGNIGRAPH_MAX_OPEN_TENANT_STORES", "many"),
        ("COGNIGRAPH_TENANT_STORE_IDLE_SECS", "-1"),
        ("COGNIGRAPH_PAGE_CACHE_BYTES", "1GiB"),
    ] {
        let error = Config::from_settings(Settings::from_pairs(&[(name, value)]))
            .err()
            .expect("refused");
        assert_eq!(
            error.0.into_iter().map(|e| e.name).collect::<Vec<_>>(),
            [name]
        );
    }
}
