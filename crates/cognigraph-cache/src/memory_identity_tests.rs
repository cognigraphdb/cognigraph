//! A result entry answers its own key only for the query vector it was
//! computed for: the normalized text alone does not make two queries the
//! same. A supplied vector is compared with the stored one and the
//! configured thresholds decide, as they do for any other similar entry.

use super::*;
use crate::types::CacheStore;

fn cache() -> InMemoryCache {
    InMemoryCache::new(CacheConfig {
        enabled: true,
        ttl_secs: 300,
        max_entries: 16,
        max_bytes: usize::MAX,
        similarity_floor: 0.7,
        strong_threshold: 0.97,
        backend: CacheStore::Memory,
        path: None,
    })
}

/// "IT" and "it" normalize to one key.
fn key() -> CacheKey {
    CacheKey {
        collection: "embeddings".into(),
        search_mode: SearchMode::Semantic,
        normalized_query: crate::normalize_query("IT"),
        params: "p".into(),
    }
}

fn hit(id: &str) -> SearchHit {
    SearchHit {
        document: serde_json::json!({"document_id": id}),
        score: 1.0,
        source: None,
    }
}

#[tokio::test]
async fn a_key_match_with_an_unrelated_vector_is_a_miss() {
    let cache = cache();
    cache
        .put_results(&key(), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;

    assert!(
        cache.get_results(&key(), Some(&[0.0, 1.0])).await.is_none(),
        "an orthogonal vector under the same normalized text reused the entry"
    );
    let stats = cache.stats.snapshot();
    assert_eq!((stats.hits_direct, stats.misses), (0, 1));
}

#[tokio::test]
async fn an_exact_repeat_still_hits_with_similarity_one() {
    let cache = cache();
    cache
        .put_results(&key(), Some(vec![1.0, 1.0]), vec![hit("docs/a")], None)
        .await;

    // Its unit vector times itself is 0.9999999999999998.
    let found = cache.get_results(&key(), Some(&[1.0, 1.0])).await.unwrap();
    assert_eq!(found.similarity, 1.0);
    assert_eq!(found.results[0].document["document_id"], "docs/a");
    assert_eq!(cache.stats.snapshot().hits_direct, 1);
}

#[tokio::test]
async fn a_key_match_with_a_weaker_vector_is_weighed_by_its_similarity() {
    let cache = cache();
    cache
        .put_results(&key(), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;

    let found = cache.get_results(&key(), Some(&[0.8, 0.6])).await.unwrap();
    assert!(
        (found.similarity - 0.8).abs() < 1e-12,
        "{}",
        found.similarity
    );
    let stats = cache.stats.snapshot();
    assert_eq!((stats.hits_direct, stats.hits_assisted), (0, 1));
}

#[tokio::test]
async fn a_key_match_with_a_vector_below_the_floor_is_a_miss() {
    let cache = cache();
    cache
        .put_results(&key(), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;

    // Cosine 0.6, under the 0.7 floor.
    assert!(cache.get_results(&key(), Some(&[0.6, 0.8])).await.is_none());
}

#[tokio::test]
async fn an_entry_stored_without_a_vector_cannot_vouch_for_one() {
    let cache = cache();
    cache
        .put_results(&key(), None, vec![hit("docs/a")], None)
        .await;

    assert!(cache.get_results(&key(), Some(&[1.0, 0.0])).await.is_none());
    // A lookup that supplies no vector is decided by the key alone.
    assert!(cache.get_results(&key(), None).await.is_some());
}

#[tokio::test]
async fn a_lookup_without_a_vector_is_decided_by_the_key() {
    let cache = cache();
    cache
        .put_results(&key(), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;

    let found = cache.get_results(&key(), None).await.unwrap();
    assert_eq!(found.similarity, 1.0);
}

#[tokio::test]
async fn a_rejected_key_match_leaves_a_similar_entry_usable() {
    let cache = cache();
    cache
        .put_results(&key(), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;
    let other = CacheKey {
        normalized_query: "other".into(),
        ..key()
    };
    cache
        .put_results(&other, Some(vec![0.0, 1.0]), vec![hit("docs/b")], None)
        .await;

    let found = cache.get_results(&key(), Some(&[0.0, 1.0])).await.unwrap();
    assert_eq!(found.results[0].document["document_id"], "docs/b");
    assert!(found.similarity >= 0.97);
}
