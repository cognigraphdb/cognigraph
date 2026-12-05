//! Result-cache bounds: entry count and bytes, what a lookup that finds
//! nothing usable may touch, and what a hit shares instead of copying.

use std::sync::Arc;

use cognigraph_core::SearchHit;
use serde_json::json;

use super::*;
use crate::types::CacheStore;

fn config(max_entries: usize, max_bytes: usize) -> CacheConfig {
    CacheConfig {
        enabled: true,
        ttl_secs: 300,
        max_entries,
        max_bytes,
        similarity_floor: 0.7,
        strong_threshold: 0.97,
        backend: CacheStore::Memory,
        path: None,
    }
}

fn key(query: &str) -> CacheKey {
    CacheKey {
        collection: "embeddings".into(),
        search_mode: SearchMode::Semantic,
        normalized_query: query.into(),
        params: "t=0;l=10".into(),
    }
}

fn hit(id: &str, padding: usize) -> SearchHit {
    SearchHit {
        document: json!({"document_id": id, "text": "x".repeat(padding)}),
        score: 1.0,
        source: Some("test".into()),
    }
}

/// A unit vector at `degrees` in the plane.
fn at(degrees: f64) -> Vec<f64> {
    let radians = degrees.to_radians();
    vec![radians.cos(), radians.sin()]
}

async fn keys_in_lru_order(cache: &InMemoryCache) -> Vec<String> {
    // `iter` runs from most to least recently used.
    let results = cache.results.read().await;
    results
        .lru
        .iter()
        .map(|(key, _)| key.normalized_query.clone())
        .collect()
}

#[tokio::test]
async fn lookups_that_find_nothing_usable_leave_the_eviction_order_alone() {
    let cache = InMemoryCache::new(config(3, usize::MAX));
    for (name, degrees) in [("a", 0.0), ("b", 90.0), ("c", 180.0)] {
        cache
            .put_results(&key(name), Some(at(degrees)), vec![hit(name, 0)], None)
            .await;
    }
    assert_eq!(keys_in_lru_order(&cache).await, ["c", "b", "a"]);

    // 60 degrees from `a`: cosine 0.5, above zero but below the 0.7 floor;
    // further from `b` and `c`.
    for _ in 0..10 {
        assert!(
            cache
                .get_results(&key("probe"), Some(&at(300.0)))
                .await
                .is_none()
        );
    }
    assert_eq!(keys_in_lru_order(&cache).await, ["c", "b", "a"]);
    assert_eq!(cache.stats.snapshot().misses, 10);

    // The least recently used entry is still the one to go.
    cache
        .put_results(&key("d"), Some(at(270.0)), vec![hit("d", 0)], None)
        .await;
    assert_eq!(keys_in_lru_order(&cache).await, ["d", "c", "b"]);

    // A usable match is a use: it moves to the front.
    let found = cache
        .get_results(&key("probe"), Some(&at(92.0)))
        .await
        .expect("2 degrees from b is a strong match");
    assert_eq!(found.results[0].document["document_id"], "b");
    assert_eq!(keys_in_lru_order(&cache).await, ["b", "d", "c"]);
}

#[tokio::test]
async fn a_hit_shares_the_stored_results_instead_of_copying_them() {
    let cache = InMemoryCache::new(config(4, usize::MAX));
    cache
        .put_results(&key("a"), Some(at(0.0)), vec![hit("a", 1000)], None)
        .await;
    let exact = cache.get_results(&key("a"), None).await.unwrap();
    let similar = cache
        .get_results(&key("probe"), Some(&at(1.0)))
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&exact.results, &similar.results));
}

#[tokio::test]
async fn results_are_bounded_by_bytes_and_the_oldest_go_first() {
    // Each entry is a little over 10 KB of document text.
    let budget = 35_000;
    let cache = InMemoryCache::new(config(100, budget));
    for (index, name) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
        assert!(
            cache
                .put_results_if_generation(
                    0,
                    &key(name),
                    Some(at(index as f64 * 30.0)),
                    vec![hit(name, 10_000)],
                    None,
                )
                .await
        );
        let bytes = cache.results.read().await.bytes;
        assert!(bytes <= budget, "{bytes} bytes held after {name}");
    }
    assert_eq!(keys_in_lru_order(&cache).await, ["e", "d", "c"]);
    assert_eq!(cache.stats.snapshot().evictions, 2);
    // Evicted entries leave the similarity index as well.
    let indexed: usize = cache.sim_index.read().await.values().map(Vec::len).sum();
    assert_eq!(indexed, 3);

    // Replacing an entry releases the bytes of the old one.
    let before = cache.results.read().await.bytes;
    cache
        .put_results(&key("e"), Some(at(0.0)), vec![hit("e", 10_000)], None)
        .await;
    assert_eq!(cache.results.read().await.bytes, before);
    assert_eq!(cache.stats.snapshot().evictions, 2);
}

#[tokio::test]
async fn an_entry_larger_than_the_budget_is_not_stored_and_evicts_nothing() {
    let cache = InMemoryCache::new(config(100, 20_000));
    cache
        .put_results(&key("small"), Some(at(0.0)), vec![hit("small", 10)], None)
        .await;
    let stored = cache
        .put_results_if_generation(
            0,
            &key("huge"),
            Some(at(45.0)),
            vec![hit("huge", 50_000)],
            None,
        )
        .await;
    assert!(!stored);
    assert_eq!(keys_in_lru_order(&cache).await, ["small"]);
    assert!(cache.get_results(&key("huge"), None).await.is_none());

    // An oversize replacement removes the stale entry it would have replaced.
    let stored = cache
        .put_results_if_generation(
            0,
            &key("small"),
            Some(at(0.0)),
            vec![hit("small", 50_000)],
            None,
        )
        .await;
    assert!(!stored);
    assert!(keys_in_lru_order(&cache).await.is_empty());
    assert_eq!(cache.results.read().await.bytes, 0);
    assert!(cache.sim_index.read().await.is_empty());
}

#[tokio::test]
async fn the_entry_count_is_a_bound_not_a_reservation() {
    // The largest allowed count costs nothing until entries arrive.
    let large = InMemoryCache::new(config(100_000, usize::MAX));
    assert_eq!(large.entry_count().await, 0);
    let small = InMemoryCache::new(config(2, usize::MAX));
    for (index, name) in ["a", "b", "c"].into_iter().enumerate() {
        small
            .put_results(
                &key(name),
                Some(at(index as f64 * 50.0)),
                vec![hit(name, 0)],
                None,
            )
            .await;
        small.put_embedding(name, "model", at(0.0)).await;
    }
    assert_eq!(keys_in_lru_order(&small).await, ["c", "b"]);
    assert_eq!(small.embeddings.read().await.len(), 2);
    assert!(small.get_embedding("a", "model").await.is_none());
}

#[tokio::test]
async fn vectors_that_cannot_be_compared_never_match() {
    let cache = InMemoryCache::new(config(4, usize::MAX));
    cache
        .put_results(&key("a"), Some(at(0.0)), vec![hit("a", 0)], None)
        .await;
    // A zero vector stores the entry for exact lookups only.
    cache
        .put_results(
            &key("zero"),
            Some(vec![0.0, 0.0]),
            vec![hit("zero", 0)],
            None,
        )
        .await;
    assert!(cache.get_results(&key("zero"), None).await.is_some());
    for probe in [
        vec![0.0, 0.0],
        vec![1.0, 0.0, 0.0],
        vec![f64::NAN, 1.0],
        vec![f64::INFINITY, 0.0],
        vec![],
    ] {
        assert!(
            cache
                .get_results(&key("probe"), Some(&probe))
                .await
                .is_none(),
            "{probe:?}"
        );
    }
}
