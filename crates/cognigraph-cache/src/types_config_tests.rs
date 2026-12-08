//! Cache settings are refused when unrecognised or out of range.

use cognigraph_core::settings::Settings;

use super::{CacheConfig, CacheStore};

fn read(pairs: &[(&str, &str)]) -> (CacheConfig, Vec<String>) {
    let mut settings = Settings::from_pairs(pairs);
    let config = CacheConfig::from_settings(&mut settings);
    let refused = settings
        .finish()
        .err()
        .map(|error| error.0.into_iter().map(|e| e.name).collect())
        .unwrap_or_default();
    (config, refused)
}

#[test]
fn nothing_set_gives_the_documented_defaults() {
    let (config, refused) = read(&[]);
    assert!(refused.is_empty());
    assert!(!config.enabled);
    assert_eq!(config.ttl_secs, 900);
    assert_eq!(config.max_entries, 1000);
    assert_eq!(config.max_bytes, 128 * 1024 * 1024);
    assert_eq!(config.similarity_floor, 0.7);
    assert_eq!(config.strong_threshold, 0.97);
    assert_eq!(config.backend, CacheStore::Memory);
    assert_eq!(config.path, None);
}

#[test]
fn each_setting_is_refused_by_name_and_keeps_its_default() {
    for (name, value) in [
        ("COGNIGRAPH_QUERY_CACHE_ENABLED", "True"),
        ("COGNIGRAPH_QUERY_CACHE_ENABLED", ""),
        // A lifetime or size of zero is a cache that holds nothing.
        ("COGNIGRAPH_QUERY_CACHE_TTL_SECS", "0"),
        ("COGNIGRAPH_QUERY_CACHE_TTL_SECS", "15m"),
        ("COGNIGRAPH_QUERY_CACHE_TTL_SECS", "-900"),
        ("COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES", "0"),
        ("COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES", "1e3"),
        ("COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES", "99999999999999999999"),
        // Above the ceiling: the entry count is a bound, not a capacity to
        // reserve, but an unbounded count makes every lookup unbounded too.
        ("COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES", "100001"),
        ("COGNIGRAPH_QUERY_CACHE_MAX_BYTES", "0"),
        ("COGNIGRAPH_QUERY_CACHE_MAX_BYTES", "128MiB"),
        // NaN parses as a float and compares false with everything.
        ("COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR", "nan"),
        ("COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR", "-0.01"),
        ("COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR", "70"),
        ("COGNIGRAPH_QUERY_CACHE_STRONG_THRESHOLD", "inf"),
        ("COGNIGRAPH_QUERY_CACHE_STRONG_THRESHOLD", "1.01"),
        ("COGNIGRAPH_QUERY_CACHE_STRONG_THRESHOLD", "0,97"),
        ("COGNIGRAPH_QUERY_CACHE_BACKEND", "redis"),
        ("COGNIGRAPH_QUERY_CACHE_BACKEND", "Persistent"),
    ] {
        let (config, refused) = read(&[(name, value)]);
        assert_eq!(refused, [name], "{name}={value:?}");
        let defaults = CacheConfig::default();
        assert_eq!(config.enabled, defaults.enabled);
        assert_eq!(config.ttl_secs, defaults.ttl_secs);
        assert_eq!(config.max_entries, defaults.max_entries);
        assert_eq!(config.max_bytes, defaults.max_bytes);
        assert_eq!(config.similarity_floor, defaults.similarity_floor);
        assert_eq!(config.strong_threshold, defaults.strong_threshold);
        assert_eq!(config.backend, defaults.backend);
    }
}

#[test]
fn settings_are_checked_while_the_cache_is_off() {
    let (config, refused) = read(&[
        ("COGNIGRAPH_QUERY_CACHE_ENABLED", "false"),
        ("COGNIGRAPH_QUERY_CACHE_TTL_SECS", "soon"),
    ]);
    assert!(!config.enabled);
    assert_eq!(refused, ["COGNIGRAPH_QUERY_CACHE_TTL_SECS"]);
}

#[test]
fn the_edges_of_each_range_are_accepted() {
    let (config, refused) = read(&[
        ("COGNIGRAPH_QUERY_CACHE_ENABLED", "true"),
        ("COGNIGRAPH_QUERY_CACHE_TTL_SECS", "1"),
        ("COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES", "1"),
        ("COGNIGRAPH_QUERY_CACHE_MAX_BYTES", "1"),
        ("COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR", "0"),
        ("COGNIGRAPH_QUERY_CACHE_STRONG_THRESHOLD", "1"),
        ("COGNIGRAPH_QUERY_CACHE_BACKEND", "memory"),
    ]);
    assert!(refused.is_empty(), "{refused:?}");
    assert!(config.enabled);
    assert_eq!((config.ttl_secs, config.max_entries), (1, 1));
    assert_eq!(config.max_bytes, 1);
    assert_eq!(
        (config.similarity_floor, config.strong_threshold),
        (0.0, 1.0)
    );
    assert_eq!(config.backend, CacheStore::Memory);
    let (config, refused) = read(&[("COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES", "100000")]);
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(config.max_entries, 100_000);
}

#[test]
fn the_persistent_store_needs_a_path() {
    let persistent = ("COGNIGRAPH_QUERY_CACHE_BACKEND", "persistent");
    let (_, refused) = read(&[persistent]);
    assert_eq!(refused, ["COGNIGRAPH_QUERY_CACHE_PATH"]);
    // An empty path is no path.
    let (_, refused) = read(&[persistent, ("COGNIGRAPH_QUERY_CACHE_PATH", "")]);
    assert_eq!(refused, ["COGNIGRAPH_QUERY_CACHE_PATH"]);
    let (config, refused) = read(&[
        persistent,
        ("COGNIGRAPH_QUERY_CACHE_PATH", "/data/query-cache.redb"),
    ]);
    assert!(refused.is_empty());
    assert_eq!(config.backend, CacheStore::Persistent);
    assert_eq!(config.path.as_deref(), Some("/data/query-cache.redb"));
    assert_eq!(config.backend.to_string(), "persistent");
}
