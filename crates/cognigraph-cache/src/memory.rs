use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use lru::LruCache;
use tokio::sync::RwLock;

use cognigraph_core::SearchHit;

use crate::similarity::{unit_similarity, unit_vector};
use crate::size::entry_bytes;
use crate::traits::QueryCache;
use crate::types::{CacheConfig, CacheEntry, CacheHit, CacheKey, CacheStats, SearchMode};

type EmbeddingCache = LruCache<(String, String), CacheEntry<Vec<f64>>>;
/// (collection, search_mode, params) → [(unit query vector, cache_key)].
/// Params partition the buckets so a similar query can never borrow results
/// that were computed under different request parameters. Vectors are
/// stored at length one, so a comparison is a single dot product.
type SimilarityIndex = HashMap<(String, SearchMode, String), Vec<(Arc<[f64]>, CacheKey)>>;

/// A cached result list with the bytes it is charged against the budget and
/// the unit query vector it was computed for (shared with the similarity
/// index; `None` when it was stored without a usable vector).
struct StoredResults {
    entry: CacheEntry<Arc<Vec<SearchHit>>>,
    unit: Option<Arc<[f64]>>,
    bytes: usize,
}

/// How similar a lookup's unit vector is to the one an entry was stored
/// with. Without a direction on either side there is nothing to compare:
/// the entry cannot vouch for that query.
fn stored_similarity(query: Option<&[f64]>, stored: Option<&[f64]>) -> Option<f64> {
    let (query, stored) = query.zip(stored)?;
    if query == stored {
        return Some(1.0);
    }
    unit_similarity(query, stored)
}

/// The result LRU and the bytes its entries hold. Neither LRU reserves
/// capacity up front: the configured count is enforced on insertion.
struct Results {
    lru: LruCache<CacheKey, StoredResults>,
    bytes: usize,
}

impl Results {
    fn remove(&mut self, key: &CacheKey) -> Option<StoredResults> {
        let removed = self.lru.pop(key)?;
        self.bytes -= removed.bytes;
        Some(removed)
    }

    fn pop_oldest(&mut self) -> Option<CacheKey> {
        let (key, removed) = self.lru.pop_lru()?;
        self.bytes -= removed.bytes;
        Some(key)
    }

    fn clear(&mut self) {
        self.lru.clear();
        self.bytes = 0;
    }
}

/// In-memory query cache with LRU eviction and similarity-aware lookup.
pub struct InMemoryCache {
    config: CacheConfig,
    stats: CacheStats,
    /// Advanced by every result invalidation. A search captures this before
    /// reading backend data and may insert only if it is unchanged.
    result_generation: AtomicU64,
    /// Embedding cache: (exact query text, model) → embedding vector. The
    /// key is the text the provider embedded, so "IT" and "it" never share.
    embeddings: RwLock<EmbeddingCache>,
    /// Search result cache: CacheKey → results, bounded by count and bytes
    results: RwLock<Results>,
    /// Similarity index: (collection, search_mode, params) → unit vectors.
    /// Used for scanning cached embeddings to find similar queries.
    sim_index: RwLock<SimilarityIndex>,
    /// Test hook: a similarity scan stops here after scoring its candidates
    /// and before fetching them, so a test can change the cache in between.
    #[cfg(test)]
    scan_pause: std::sync::Mutex<Option<ScanPause>>,
}

/// Signals that a scan has scored its candidates, then waits to resume.
#[cfg(test)]
struct ScanPause {
    scored: tokio::sync::oneshot::Sender<()>,
    resume: tokio::sync::oneshot::Receiver<()>,
}

impl InMemoryCache {
    pub fn new(config: CacheConfig) -> Self {
        Self {
            stats: CacheStats::new(),
            result_generation: AtomicU64::new(0),
            embeddings: RwLock::new(LruCache::unbounded()),
            results: RwLock::new(Results {
                lru: LruCache::unbounded(),
                bytes: 0,
            }),
            sim_index: RwLock::new(HashMap::new()),
            #[cfg(test)]
            scan_pause: std::sync::Mutex::new(None),
            config,
        }
    }

    /// Stop the next similarity scan between scoring and fetching. The
    /// first receiver completes once it has scored; sending on the returned
    /// sender lets it go on.
    #[cfg(test)]
    fn pause_next_scan(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (scored_tx, scored_rx) = tokio::sync::oneshot::channel();
        let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
        *self.scan_pause.lock().expect("scan pause lock") = Some(ScanPause {
            scored: scored_tx,
            resume: resume_rx,
        });
        (scored_rx, resume_tx)
    }

    #[cfg(test)]
    async fn scan_scored(&self) {
        let pause = self.scan_pause.lock().expect("scan pause lock").take();
        if let Some(pause) = pause {
            let _ = pause.scored.send(());
            let _ = pause.resume.await;
        }
    }

    fn max_entries(&self) -> usize {
        self.config.max_entries.max(1)
    }

    /// Remove a key from the similarity index.
    fn remove_from_sim_index(index: &mut SimilarityIndex, key: &CacheKey) {
        let bucket_key = (
            key.collection.clone(),
            key.search_mode.clone(),
            key.params.clone(),
        );
        if let Some(bucket) = index.get_mut(&bucket_key) {
            bucket.retain(|(_, k)| k != key);
            if bucket.is_empty() {
                index.remove(&bucket_key);
            }
        }
    }

    /// Remove similarity-index entries only when their result entry is still
    /// absent/expired. Re-checking under the canonical sim-index -> results
    /// lock order avoids deleting a concurrent replacement for the same key.
    async fn remove_stale_from_sim_index(&self, keys: &[CacheKey]) {
        if keys.is_empty() {
            return;
        }
        let mut sim = self.sim_index.write().await;
        let mut cache = self.results.write().await;
        for key in keys {
            let stale = match cache.lru.peek(key) {
                Some(stored) if !stored.entry.is_expired() => false,
                Some(_) => {
                    cache.remove(key);
                    true
                }
                None => true,
            };
            if stale {
                Self::remove_from_sim_index(&mut sim, key);
            }
        }
    }

    async fn put_results_inner(
        &self,
        expected_generation: Option<u64>,
        key: &CacheKey,
        query_embedding: Option<Vec<f64>>,
        results: Vec<SearchHit>,
        meta: Option<serde_json::Value>,
    ) -> bool {
        let unit: Option<Arc<[f64]>> = query_embedding
            .as_deref()
            .and_then(unit_vector)
            .map(Into::into);
        let bytes = entry_bytes(key, &results, meta.as_ref(), unit.as_ref().map(|u| u.len()));
        let stored = StoredResults {
            entry: CacheEntry {
                data: Arc::new(results),
                meta,
                inserted_at: std::time::Instant::now(),
                ttl: self.config.ttl(),
            },
            unit: unit.clone(),
            bytes,
        };

        // Invalidation takes the same locks in the same order and advances
        // the generation while holding them, making check + insert atomic.
        let mut sim = self.sim_index.write().await;
        let mut cache = self.results.write().await;
        if expected_generation
            .is_some_and(|expected| self.result_generation.load(Ordering::Acquire) != expected)
        {
            return false;
        }
        // A key has exactly one similarity-index row. Remove it even when the
        // result LRU no longer contains the old entry (for example, an exact
        // expiry raced with this replacement). The replaced entry goes too:
        // it answered an older search than this one.
        Self::remove_from_sim_index(&mut sim, key);
        cache.remove(key);
        if bytes > self.config.max_bytes {
            tracing::debug!(
                collection = %key.collection,
                bytes,
                max_bytes = self.config.max_bytes,
                "Result entry larger than the cache budget; not cached"
            );
            return false;
        }
        while cache.lru.len() >= self.max_entries() || cache.bytes + bytes > self.config.max_bytes {
            let Some(evicted) = cache.pop_oldest() else {
                break;
            };
            self.stats.record_eviction();
            Self::remove_from_sim_index(&mut sim, &evicted);
        }
        cache.bytes += bytes;
        cache.lru.push(key.clone(), stored);
        if let Some(unit) = unit {
            let bucket_key = (
                key.collection.clone(),
                key.search_mode.clone(),
                key.params.clone(),
            );
            sim.entry(bucket_key).or_default().push((unit, key.clone()));
        }
        true
    }

    /// The live entry under `key`, marked as used; an expired one is removed.
    fn use_entry(
        cache: &mut Results,
        key: &CacheKey,
    ) -> Option<(Arc<Vec<SearchHit>>, Option<serde_json::Value>)> {
        if cache.lru.peek(key)?.entry.is_expired() {
            cache.remove(key);
            return None;
        }
        let stored = cache.lru.get(key)?;
        Some((stored.entry.data.clone(), stored.entry.meta.clone()))
    }
}

#[async_trait]
impl QueryCache for InMemoryCache {
    async fn get_embedding(&self, query: &str, model: &str) -> Option<Vec<f64>> {
        let key = (query.to_string(), model.to_string());
        let mut cache = self.embeddings.write().await;

        if let Some(entry) = cache.get(&key) {
            if entry.is_expired() {
                cache.pop(&key);
                return None;
            }
            return Some(entry.data.clone());
        }
        None
    }

    async fn put_embedding(&self, query: &str, model: &str, embedding: Vec<f64>) {
        // An empty vector could only be replayed as a wrong answer.
        if embedding.is_empty() {
            return;
        }
        let key = (query.to_string(), model.to_string());
        let entry = CacheEntry {
            data: embedding,
            meta: None,
            inserted_at: std::time::Instant::now(),
            ttl: self.config.ttl(),
        };
        let mut cache = self.embeddings.write().await;
        cache.pop(&key);
        while cache.len() >= self.max_entries() {
            cache.pop_lru();
        }
        cache.put(key, entry);
    }

    async fn get_results(
        &self,
        key: &CacheKey,
        query_embedding: Option<&[f64]>,
    ) -> Option<CacheHit> {
        // Only entries that could be used count: at or above the strong
        // threshold, or above the floor.
        let floor = self.config.similarity_floor;
        let strong = self.config.strong_threshold;
        let usable = |similarity: f64| {
            similarity > 0.0
                && (similarity >= strong || crate::cache_weight(similarity, floor) > 0.0)
        };
        let query_unit = query_embedding.map(unit_vector);

        // 1. The entry under this key. Normalized text alone does not make
        // two queries the same: when the caller gives a vector, the entry is
        // weighed by how similar its own vector is, like any other entry.
        // Without one, the key decides.
        let (exact, expired_exact) = {
            let mut cache = self.results.write().await;
            let similarity = cache.lru.peek(key).and_then(|stored| match &query_unit {
                None => Some(1.0),
                Some(query) => stored_similarity(query.as_deref(), stored.unit.as_deref())
                    .filter(|similarity| usable(*similarity)),
            });
            let present = cache.lru.peek(key).is_some();
            let exact = similarity
                .and_then(|similarity| Some((Self::use_entry(&mut cache, key)?, similarity)));
            (exact, present && cache.lru.peek(key).is_none())
        };
        if let Some(((results, meta), similarity)) = exact {
            if similarity >= strong || query_unit.is_none() {
                self.stats.record_hit_direct();
            } else {
                self.stats.record_hit_assisted();
            }
            tracing::debug!(
                collection = %key.collection,
                query = %key.normalized_query,
                similarity,
                "Cache hit (same key)"
            );
            return Some(CacheHit {
                results,
                similarity,
                meta,
            });
        }
        if expired_exact {
            self.remove_stale_from_sim_index(std::slice::from_ref(key))
                .await;
        }

        // 2. Try similarity-aware lookup if a comparable embedding is given.
        // Anything unusable is a miss that copies nothing and leaves the
        // eviction order as it was.
        if let Some(query) = query_unit.flatten() {
            let bucket_key = (
                key.collection.clone(),
                key.search_mode.clone(),
                key.params.clone(),
            );
            // Snapshot candidates, then release the index lock before touching
            // results. `put_results` uses sim-index -> results, so nesting the
            // reverse order here would deadlock at capacity. Each candidate
            // keeps the vector it was scored against: the entry may be
            // replaced before it is fetched.
            let mut candidates: Vec<(f64, Arc<[f64]>, CacheKey)> = {
                let sim_index = self.sim_index.read().await;
                sim_index
                    .get(&bucket_key)
                    .into_iter()
                    .flatten()
                    .filter_map(|(cached, cached_key)| {
                        let similarity = unit_similarity(&query, cached)?;
                        usable(similarity).then(|| (similarity, cached.clone(), cached_key.clone()))
                    })
                    .collect()
            };
            candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
            #[cfg(test)]
            self.scan_scored().await;

            let mut stale_keys = Vec::new();
            for (similarity, scored, similar_key) in candidates {
                let found = {
                    let mut cache = self.results.write().await;
                    // A same-key replacement since scoring holds another
                    // list, computed for another vector: the score does not
                    // describe it. Skip it; it is live, not stale.
                    if cache
                        .lru
                        .peek(&similar_key)
                        .is_some_and(|stored| stored.unit.as_deref() != Some(&*scored))
                    {
                        continue;
                    }
                    Self::use_entry(&mut cache, &similar_key)
                };
                let Some((results, meta)) = found else {
                    stale_keys.push(similar_key);
                    continue;
                };
                self.remove_stale_from_sim_index(&stale_keys).await;
                if similarity >= strong {
                    self.stats.record_hit_direct();
                } else {
                    self.stats.record_hit_assisted();
                }
                tracing::debug!(
                    collection = %key.collection,
                    similarity,
                    original_query = %similar_key.normalized_query,
                    "Cache hit (similarity={similarity:.3})"
                );
                return Some(CacheHit {
                    results,
                    similarity,
                    meta,
                });
            }
            self.remove_stale_from_sim_index(&stale_keys).await;
        }

        self.stats.record_miss();
        None
    }

    async fn put_results(
        &self,
        key: &CacheKey,
        query_embedding: Option<Vec<f64>>,
        results: Vec<SearchHit>,
        meta: Option<serde_json::Value>,
    ) {
        self.put_results_inner(None, key, query_embedding, results, meta)
            .await;
    }

    fn result_generation(&self) -> u64 {
        self.result_generation.load(Ordering::Acquire)
    }

    async fn put_results_if_generation(
        &self,
        expected_generation: u64,
        key: &CacheKey,
        query_embedding: Option<Vec<f64>>,
        results: Vec<SearchHit>,
        meta: Option<serde_json::Value>,
    ) -> bool {
        self.put_results_inner(
            Some(expected_generation),
            key,
            query_embedding,
            results,
            meta,
        )
        .await
    }

    async fn invalidate(&self, key: &CacheKey) {
        let mut sim = self.sim_index.write().await;
        let mut cache = self.results.write().await;
        self.result_generation.fetch_add(1, Ordering::AcqRel);
        cache.remove(key);
        Self::remove_from_sim_index(&mut sim, key);
    }

    async fn invalidate_collection(&self, collection: &str) {
        let mut sim = self.sim_index.write().await;
        let mut cache = self.results.write().await;
        self.result_generation.fetch_add(1, Ordering::AcqRel);
        let keys_to_remove: Vec<CacheKey> = cache
            .lru
            .iter()
            .filter(|(k, _)| k.collection == collection)
            .map(|(k, _)| k.clone())
            .collect();

        if keys_to_remove.is_empty() {
            return;
        }

        let count = keys_to_remove.len();
        for key in &keys_to_remove {
            cache.remove(key);
        }
        for key in &keys_to_remove {
            Self::remove_from_sim_index(&mut sim, key);
        }

        self.stats.record_invalidation();
        tracing::debug!(
            collection = %collection,
            invalidated = count,
            "Cache invalidated for collection"
        );
    }

    async fn invalidate_results(&self) {
        let mut sim = self.sim_index.write().await;
        let mut cache = self.results.write().await;
        self.result_generation.fetch_add(1, Ordering::AcqRel);
        if cache.lru.is_empty() && sim.is_empty() {
            return;
        }
        cache.clear();
        sim.clear();
        self.stats.record_invalidation();
    }

    async fn clear(&self) {
        self.embeddings.write().await.clear();
        let mut sim = self.sim_index.write().await;
        let mut results = self.results.write().await;
        self.result_generation.fetch_add(1, Ordering::AcqRel);
        results.clear();
        sim.clear();
    }

    fn stats(&self) -> &CacheStats {
        &self.stats
    }

    async fn entry_count(&self) -> usize {
        self.results.read().await.lru.len()
    }

    fn config(&self) -> &CacheConfig {
        &self.config
    }
}

#[cfg(test)]
#[path = "memory_bounds_tests.rs"]
mod bounds_tests;

#[cfg(test)]
#[path = "memory_identity_tests.rs"]
mod identity_tests;

#[cfg(test)]
#[path = "memory_scan_race_tests.rs"]
mod scan_race_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::CacheStore;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn config(max_entries: usize) -> CacheConfig {
        CacheConfig {
            enabled: true,
            ttl_secs: 300,
            max_entries,
            max_bytes: usize::MAX,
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

    fn hit(id: &str) -> SearchHit {
        SearchHit {
            document: serde_json::json!({"document_id": id}),
            score: 1.0,
            source: Some("test".into()),
        }
    }

    #[tokio::test]
    async fn capacity_put_does_not_hold_results_while_waiting_for_similarity_index() {
        let cache = Arc::new(InMemoryCache::new(config(1)));
        let first = key("first");
        cache
            .put_results(&first, Some(vec![1.0, 0.0]), vec![hit("docs/first")], None)
            .await;

        // Hold the index against the capacity-evicting put. The put must wait
        // before taking `results`, otherwise this exact lookup would form the
        // old sim-read -> results / results -> sim-write deadlock.
        let index_guard = cache.sim_index.read().await;
        let writer_cache = cache.clone();
        let started = Arc::new(tokio::sync::Barrier::new(2));
        let writer_started = started.clone();
        let writer = tokio::spawn(async move {
            writer_started.wait().await;
            writer_cache
                .put_results(
                    &key("second"),
                    Some(vec![0.9, 0.1]),
                    vec![hit("docs/second")],
                    None,
                )
                .await;
        });
        started.wait().await;
        // Give the already-scheduled writer a chance to contend on the held
        // similarity lock. Generous operation timeouts avoid loaded-CI flakes.
        tokio::time::sleep(Duration::from_millis(10)).await;

        let exact = tokio::time::timeout(Duration::from_secs(2), cache.get_results(&first, None))
            .await
            .expect("exact lookup blocked behind an index-waiting writer");
        assert!(exact.is_some());

        drop(index_guard);
        tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .expect("capacity writer deadlocked")
            .expect("capacity writer panicked");
    }

    #[tokio::test]
    async fn expired_closest_candidate_does_not_shadow_next_live_match() {
        let cache = InMemoryCache::new(config(3));
        let stale = key("stale-nearest");
        let live = key("live-second");
        cache
            .put_results(&stale, Some(vec![1.0, 0.0]), vec![hit("docs/stale")], None)
            .await;
        cache
            .put_results(&live, Some(vec![0.95, 0.05]), vec![hit("docs/live")], None)
            .await;
        cache
            .results
            .write()
            .await
            .lru
            .peek_mut(&stale)
            .expect("stale entry exists")
            .entry
            .inserted_at = Instant::now() - Duration::from_secs(301);

        let found = cache
            .get_results(&key("probe"), Some(&[1.0, 0.0]))
            .await
            .expect("the next live candidate should win");
        assert_eq!(found.results[0].document["document_id"], "docs/live");

        let index = cache.sim_index.read().await;
        assert!(
            index
                .values()
                .flatten()
                .all(|(_, indexed_key)| indexed_key != &stale),
            "expired key remained in the similarity index"
        );
    }

    #[tokio::test]
    async fn replacing_a_key_is_not_counted_as_capacity_eviction() {
        let cache = InMemoryCache::new(config(1));
        let same = key("same");
        cache
            .put_results(&same, Some(vec![1.0, 0.0]), vec![hit("docs/old")], None)
            .await;
        cache
            .put_results(&same, Some(vec![0.0, 1.0]), vec![hit("docs/new")], None)
            .await;
        assert_eq!(cache.stats.snapshot().evictions, 0);
        let index = cache.sim_index.read().await;
        let rows: Vec<_> = index
            .values()
            .flatten()
            .filter(|(_, indexed_key)| indexed_key == &same)
            .collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(*rows[0].0, [0.0, 1.0]);
    }

    #[tokio::test]
    async fn invalidation_fences_an_inflight_stale_result_put_even_when_empty() {
        let cache = InMemoryCache::new(config(2));
        cache.put_embedding("query", "model", vec![1.0, 0.0]).await;
        let captured_before_backend_read = cache.result_generation();

        // A write completes while the retrieval that captured generation 0 is
        // still in flight. The cache is empty, but the generation must advance.
        cache.invalidate_results().await;
        assert!(cache.result_generation() > captured_before_backend_read);

        let inserted = cache
            .put_results_if_generation(
                captured_before_backend_read,
                &key("stale-inflight"),
                Some(vec![1.0, 0.0]),
                vec![hit("docs/pre-write")],
                None,
            )
            .await;
        assert!(
            !inserted,
            "pre-write results repopulated after invalidation"
        );
        assert_eq!(cache.entry_count().await, 0);
        assert_eq!(
            cache.get_embedding("query", "model").await,
            Some(vec![1.0, 0.0]),
            "result invalidation should not discard query embeddings"
        );
    }
}
