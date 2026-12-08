//! Result-cache lookup cost at 1,000 and 100,000 entries: time and heap
//! allocations per lookup for a miss (nothing similar enough) and for a
//! similarity hit. Run: cargo bench -p cognigraph-cache --bench lookup
//!
//! Entries hold one small row and a 64-dimension query vector pointing in a
//! pseudo-random direction, all in one parameter bucket, which is the worst
//! case for a similarity lookup.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use cognigraph_cache::{CacheConfig, CacheKey, InMemoryCache, QueryCache, SearchMode};
use cognigraph_core::SearchHit;

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        ALLOCATED.fetch_add(new_size, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const DIMENSIONS: usize = 64;
const LOOKUPS: usize = 50;

/// A small deterministic generator, so both runs see the same vectors.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
    }

    fn vector(&mut self) -> Vec<f64> {
        (0..DIMENSIONS).map(|_| self.next()).collect()
    }
}

fn key(query: String) -> CacheKey {
    CacheKey {
        collection: "embeddings".into(),
        search_mode: SearchMode::Semantic,
        normalized_query: query,
        params: "bench".into(),
    }
}

struct Measured {
    micros: f64,
    allocations: f64,
    bytes: f64,
    hits: usize,
}

async fn measure(cache: &InMemoryCache, probes: &[Vec<f64>]) -> Measured {
    let allocations = ALLOCATIONS.load(Ordering::Relaxed);
    let bytes = ALLOCATED.load(Ordering::Relaxed);
    let started = Instant::now();
    let mut hits = 0;
    for (index, probe) in probes.iter().enumerate() {
        if cache
            .get_results(&key(format!("probe {index}")), Some(probe))
            .await
            .is_some()
        {
            hits += 1;
        }
    }
    let count = probes.len() as f64;
    Measured {
        micros: started.elapsed().as_secs_f64() * 1e6 / count,
        allocations: (ALLOCATIONS.load(Ordering::Relaxed) - allocations) as f64 / count,
        bytes: (ALLOCATED.load(Ordering::Relaxed) - bytes) as f64 / count,
        hits,
    }
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        for entries in [1_000, 100_000] {
            let cache = InMemoryCache::new(CacheConfig {
                enabled: true,
                max_entries: entries,
                ..CacheConfig::default()
            });
            let mut random = Lcg(7);
            let mut stored = Vec::with_capacity(entries);
            for index in 0..entries {
                let vector = random.vector();
                cache
                    .put_results(
                        &key(format!("query {index}")),
                        Some(vector.clone()),
                        vec![SearchHit {
                            document: serde_json::json!({"document_id": format!("docs/{index}")}),
                            score: 1.0,
                            source: Some("bench".into()),
                        }],
                        None,
                    )
                    .await;
                stored.push(vector);
            }
            let held = cache.entry_count().await;

            // Misses: fresh random directions, far from every entry.
            let misses: Vec<Vec<f64>> = (0..LOOKUPS).map(|_| random.vector()).collect();
            let miss = measure(&cache, &misses).await;
            // Hits: a stored direction, nudged slightly.
            let near: Vec<Vec<f64>> = (0..LOOKUPS)
                .map(|index| {
                    stored[index * (entries / LOOKUPS)]
                        .iter()
                        .map(|value| value + random.next() * 0.01)
                        .collect()
                })
                .collect();
            let hit = measure(&cache, &near).await;

            for (name, result) in [("miss", miss), ("similarity hit", hit)] {
                println!(
                    "{entries:>7} entries ({held} held), {name:<14}: {:>9.1} us, {:>9.1} allocations, {:>12.0} bytes allocated per lookup ({} of {LOOKUPS} found)",
                    result.micros, result.allocations, result.bytes, result.hits
                );
            }
        }
    });
}
