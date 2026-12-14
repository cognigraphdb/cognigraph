//! A similarity scan scores its candidates under the index lock and fetches
//! them afterwards. Whatever happens to an entry in between, a hit pairs a
//! result list with the similarity of the vector that list was stored with.
//! Each test stops a scan at that point, changes the cache through its
//! public calls and lets the scan finish.

use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::types::CacheStore;

fn cache() -> Arc<InMemoryCache> {
    Arc::new(InMemoryCache::new(CacheConfig {
        enabled: true,
        ttl_secs: 300,
        max_entries: 16,
        max_bytes: usize::MAX,
        similarity_floor: 0.5,
        strong_threshold: 0.95,
        backend: CacheStore::Memory,
        path: None,
    }))
}

fn key(query: &str) -> CacheKey {
    CacheKey {
        collection: "docs".into(),
        search_mode: SearchMode::Semantic,
        normalized_query: query.into(),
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

fn ids(found: &CacheHit) -> Vec<String> {
    found
        .results
        .iter()
        .map(|row| row.document["document_id"].as_str().unwrap().to_string())
        .collect()
}

/// Look up `other` with `[1, 0]`, run `between` while the scan is stopped
/// after scoring, then let the scan finish. Bounded, so a lock-order
/// deadlock fails the test instead of hanging it.
async fn scan_with<F, Fut>(cache: &Arc<InMemoryCache>, between: F) -> Option<CacheHit>
where
    F: FnOnce(Arc<InMemoryCache>) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let (scored, resume) = cache.pause_next_scan();
    let reader_cache = cache.clone();
    let reader = tokio::spawn(async move {
        reader_cache
            .get_results(&key("other"), Some(&[1.0, 0.0]))
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), scored)
        .await
        .expect("the scan never reached scoring")
        .expect("the scan dropped its pause");
    tokio::time::timeout(Duration::from_secs(5), between(cache.clone()))
        .await
        .expect("a cache call blocked behind the paused scan");
    resume.send(()).expect("the scan is waiting");
    tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .expect("the scan did not complete")
        .expect("the scan panicked")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unchanged_candidate_is_returned_with_its_score() {
    let cache = cache();
    cache
        .put_results(&key("it"), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;

    let found = scan_with(&cache, |_| async {})
        .await
        .expect("the unchanged entry is a hit");
    assert_eq!(ids(&found), ["docs/a"]);
    assert_eq!(found.similarity, 1.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_candidate_replaced_with_another_vector_is_not_returned_with_the_old_score() {
    let cache = cache();
    cache
        .put_results(&key("it"), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;

    let found = scan_with(&cache, |cache| async move {
        cache
            .put_results(&key("it"), Some(vec![0.0, 1.0]), vec![hit("docs/b")], None)
            .await;
    })
    .await;
    assert!(
        found.is_none(),
        "the replacement was returned with the replaced vector's similarity: {:?}",
        found.map(|found| (ids(&found), found.similarity))
    );

    // The replacement is kept and answers its own vector.
    let own = cache
        .get_results(&key("probe"), Some(&[0.0, 1.0]))
        .await
        .expect("the replacement answers its own vector");
    assert_eq!(ids(&own), ["docs/b"]);
    assert!(
        cache
            .get_results(&key("other"), Some(&[1.0, 0.0]))
            .await
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replacement_that_is_still_similar_is_not_given_the_old_score() {
    let cache = cache();
    cache
        .put_results(&key("it"), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;

    // Similar enough to be an assisted hit at 0.8, never a direct one at 1.
    let found = scan_with(&cache, |cache| async move {
        cache
            .put_results(&key("it"), Some(vec![0.8, 0.6]), vec![hit("docs/c")], None)
            .await;
    })
    .await;
    if let Some(found) = found {
        assert!(
            (found.similarity - 0.8).abs() < 1e-9,
            "{:?} came back with similarity {}, not the 0.8 of its own vector",
            ids(&found),
            found.similarity
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replacement_with_the_same_vector_answers_with_that_vector_score() {
    let cache = cache();
    cache
        .put_results(&key("it"), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;

    // The score was computed for this very vector: the newer list is what
    // it now answers.
    let found = scan_with(&cache, |cache| async move {
        cache
            .put_results(&key("it"), Some(vec![2.0, 0.0]), vec![hit("docs/a2")], None)
            .await;
    })
    .await
    .expect("the same vector still answers");
    assert_eq!(ids(&found), ["docs/a2"]);
    assert_eq!(found.similarity, 1.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replaced_candidate_gives_way_to_the_next_one() {
    let cache = cache();
    cache
        .put_results(&key("it"), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;
    cache
        .put_results(
            &key("near"),
            Some(vec![0.96, 0.28]),
            vec![hit("docs/n")],
            None,
        )
        .await;

    let found = scan_with(&cache, |cache| async move {
        cache
            .put_results(&key("it"), Some(vec![0.0, 1.0]), vec![hit("docs/b")], None)
            .await;
    })
    .await
    .expect("the unchanged second candidate is a hit");
    assert_eq!(ids(&found), ["docs/n"]);
    assert!(
        (found.similarity - 0.96).abs() < 1e-9,
        "{}",
        found.similarity
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invalidated_candidate_is_a_miss() {
    let cache = cache();
    cache
        .put_results(&key("it"), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;

    let found = scan_with(&cache, |cache| async move {
        cache.invalidate(&key("it")).await;
    })
    .await;
    assert!(found.is_none());

    cache
        .put_results(&key("it"), Some(vec![1.0, 0.0]), vec![hit("docs/a")], None)
        .await;
    let found = scan_with(&cache, |cache| async move {
        cache.invalidate_collection("docs").await;
    })
    .await;
    assert!(found.is_none());
    assert_eq!(cache.entry_count().await, 0);
}
