//! Stage-1 vector search cost against collection size.
//!
//! Run: cargo bench -p cognigraph-native --bench vector_candidates
//!
//! For each vector mode (embedded in memory, sidecar resident, sidecar
//! paged) and two collection sizes, searches with `limit: 10` and prints the
//! median time per query and the bytes and allocations one query makes. The
//! scan itself grows with the collection; the candidate bookkeeping should
//! grow only with the number of candidates kept (`max(4 x limit, 32)`).
//! Deterministic vectors (a fixed LCG), so runs are comparable.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use cognigraph_core::{CollectionType, GraphBackend, VectorSearchOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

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

const DIM: usize = 64;
const SIZES: [usize; 2] = [20_000, 100_000];
const QUERIES: usize = 21;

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
        (0..DIM).map(|_| self.next()).collect()
    }
}

fn load(runtime: &tokio::runtime::Runtime, backend: &NativeBackend, size: usize) {
    runtime
        .block_on(backend.ensure_collection("vecs", CollectionType::Document))
        .unwrap();
    let mut rng = Lcg(42);
    for start in (0..size).step_by(10_000) {
        let docs = (start..(start + 10_000).min(size))
            .map(|i| json!({"_key": format!("v{i:06}"), "embedding": rng.vector()}))
            .collect();
        backend.bulk_insert("vecs", docs).unwrap();
    }
}

fn measure(runtime: &tokio::runtime::Runtime, label: &str, backend: &NativeBackend, size: usize) {
    let opts = VectorSearchOpts {
        threshold: None,
        limit: 10,
        model_name: None,
        filter: Vec::new(),
    };
    let mut rng = Lcg(7);
    // The first search builds the index or opens the sidecar.
    runtime
        .block_on(backend.vector_search("vecs", &rng.vector(), &opts))
        .unwrap();
    let mut times = Vec::with_capacity(QUERIES);
    let (mut bytes, mut allocations) = (Vec::with_capacity(QUERIES), Vec::with_capacity(QUERIES));
    for _ in 0..QUERIES {
        let query = rng.vector();
        let (count, total) = (
            ALLOCATIONS.load(Ordering::Relaxed),
            ALLOCATED.load(Ordering::Relaxed),
        );
        let started = Instant::now();
        let hits = runtime
            .block_on(backend.vector_search("vecs", &query, &opts))
            .unwrap();
        times.push(started.elapsed().as_secs_f64() * 1000.0);
        allocations.push(ALLOCATIONS.load(Ordering::Relaxed) - count);
        bytes.push(ALLOCATED.load(Ordering::Relaxed) - total);
        assert_eq!(hits.len(), 10);
    }
    times.sort_by(f64::total_cmp);
    bytes.sort_unstable();
    allocations.sort_unstable();
    println!(
        "{label:<18} {size:>7} vectors: median {:>8.2} ms, {:>10} bytes, {:>7} allocations per query",
        times[QUERIES / 2],
        bytes[QUERIES / 2],
        allocations[QUERIES / 2],
    );
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for size in SIZES {
        let embedded = NativeBackend::new();
        load(&runtime, &embedded, size);
        measure(&runtime, "embedded", &embedded, size);
        drop(embedded);

        for (label, storage) in [
            ("sidecar resident", StorageMode::Resident),
            ("sidecar paged", StorageMode::Paged),
        ] {
            let dir = std::env::temp_dir().join(format!(
                "cg-vector-candidates-{}-{size}-{label}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let backend = NativeBackend::open_with_modes(
                dir.join("bench.redb"),
                VectorMode::Sidecar,
                storage,
                64 * 1024 * 1024,
            )
            .unwrap();
            load(&runtime, &backend, size);
            measure(&runtime, label, &backend, size);
            drop(backend);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
