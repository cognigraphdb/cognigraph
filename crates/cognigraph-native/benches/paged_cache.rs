//! Paged document cache cost at two fill levels, against uncached reads.
//!
//! Run: cargo bench -p cognigraph-native --bench paged_cache
//! A paged store (sidecar vectors) is filled by a bulk load, which also fills
//! the document cache (default size, 256 MiB). Per-operation latency of a warm
//! point read, an overwrite and a delete, and one depth-2 traversal, at 10,000
//! and 100,000 cached documents; the same reads with no cache are the
//! reference. Deterministic dataset so runs are comparable.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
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

use cognigraph_core::{CollectionType, GraphBackend, TraversalOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

const SIZES: [usize; 2] = [10_000, 100_000];
const ITERS: usize = 200;
const DEFAULT_CACHE: usize = 256 * 1024 * 1024;

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{name:<58} median {:>9.4} ms   p90 {:>9.4} ms",
        samples[samples.len() / 2],
        samples[(samples.len() * 9) / 10]
    );
}

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("cg-cache-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for size in SIZES {
        for (label, cache) in [("cached", DEFAULT_CACHE), ("uncached", 0)] {
            let backend = NativeBackend::open_with_modes(
                dir.join(format!("{label}-{size}.redb")),
                VectorMode::Sidecar,
                StorageMode::Paged,
                cache,
            )
            .unwrap();
            seed(&rt, &backend, size);
            let time = |name: &str, op: &mut dyn FnMut(usize)| {
                op(0);
                let before = ALLOCATIONS.load(Ordering::Relaxed);
                let samples: Vec<f64> = (1..=ITERS)
                    .map(|i| {
                        let start = Instant::now();
                        op(i);
                        start.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                let count = ALLOCATIONS.load(Ordering::Relaxed) - before;
                print!(
                    "{:.0} ops/s {:.2} allocations/op ",
                    ITERS as f64 * 1000. / samples.iter().sum::<f64>(),
                    (count - 1) as f64 / ITERS as f64
                );
                report(&format!("{label} {size} docs: {name}"), samples);
            };
            // The most recently loaded documents sit at the newest end of the
            // recency order; the oldest ones at the other.
            time("point read, newest", &mut |i| {
                let key = format!("d{}", size - 1 - (i % 50));
                rt.block_on(backend.get_document("docs", &key))
                    .unwrap()
                    .unwrap();
            });
            time("point read, oldest", &mut |i| {
                let key = format!("d{}", i % 50);
                rt.block_on(backend.get_document("docs", &key))
                    .unwrap()
                    .unwrap();
            });
            time("overwrite", &mut |i| {
                let key = format!("d{}", size / 2 + (i % 50));
                rt.block_on(backend.update_document("docs", &key, json!({"n": i})))
                    .unwrap();
            });
            time("delete", &mut |i| {
                let key = format!("d{}", size / 3 + i);
                assert!(rt.block_on(backend.delete_document("docs", &key)).unwrap());
            });
            let opts: TraversalOpts =
                serde_json::from_value(json!({"edges": [{"collection": "rels"}], "max_depth": 2}))
                    .unwrap();
            time("traverse depth 2", &mut |i| {
                let start = format!("docs/d{}", (i * 37) % (size / 4));
                rt.block_on(backend.traverse(&start, &opts)).unwrap();
            });
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn seed(rt: &tokio::runtime::Runtime, backend: &NativeBackend, size: usize) {
    rt.block_on(backend.ensure_collection("docs", CollectionType::Document))
        .unwrap();
    rt.block_on(backend.ensure_collection("rels", CollectionType::Edge))
        .unwrap();
    let docs: Vec<_> = (0..size)
        .map(|i| json!({"_key": format!("d{i}"), "title": format!("document {i}"), "n": i}))
        .collect();
    backend.bulk_insert("docs", docs).unwrap();
    // Each document links to the next three: a depth-2 traversal visits
    // up to 12 edges and 12 vertices.
    let edges: Vec<_> = (0..size)
        .flat_map(|i| {
            (1..=3).map(move |step| {
                json!({"_key": format!("e{i}-{step}"), "_from": format!("docs/d{i}"),
                       "_to": format!("docs/d{}", (i + step) % size)})
            })
        })
        .collect();
    backend.bulk_insert("rels", edges).unwrap();
}
