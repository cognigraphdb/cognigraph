//! Traversal memory against paths and distinct documents.
//!
//! Run: cargo bench -p cognigraph-native --bench traversal_memory
//!
//! A layered graph: a start vertex, then three layers of `width` vertices,
//! every vertex linked to every vertex of the next layer, so a depth-3
//! traversal returns `width + width^2 + width^3` paths over `3 x width + 1`
//! distinct vertices. Every vertex carries a 1536-dimension embedding, the
//! case where copying documents per path is most expensive. Prints the
//! paths, the distinct vertices, the bytes and allocations one traversal
//! makes, and its median time. Deterministic, so runs are comparable.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use cognigraph_core::{CollectionType, Direction, EdgeSource, GraphBackend, TraversalOpts};
use cognigraph_native::NativeBackend;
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

const DIM: usize = 1536;
const LAYERS: usize = 3;
const RUNS: usize = 5;

fn embedding(seed: usize) -> Vec<f64> {
    (0..DIM)
        .map(|i| (((seed * 31 + i * 17) % 1000) as f64 / 1000.0) - 0.5)
        .collect()
}

async fn layered(backend: &NativeBackend, width: usize) {
    backend
        .ensure_collection("v", CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection("links", CollectionType::Edge)
        .await
        .unwrap();
    let mut documents = vec![json!({"_key": "start", "embedding": embedding(0)})];
    let mut edges = Vec::new();
    let mut previous = vec!["start".to_string()];
    for layer in 0..LAYERS {
        let current: Vec<String> = (0..width).map(|i| format!("l{layer}n{i}")).collect();
        for key in &current {
            documents.push(json!({"_key": key, "embedding": embedding(documents.len())}));
        }
        for from in &previous {
            for to in &current {
                edges.push(json!({
                    "_key": format!("{from}-{to}"),
                    "_from": format!("v/{from}"),
                    "_to": format!("v/{to}"),
                }));
            }
        }
        previous = current;
    }
    backend.bulk_insert("v", documents).unwrap();
    backend.bulk_insert("links", edges).unwrap();
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let opts = TraversalOpts {
        max_depth: LAYERS as u32,
        min_depth: 1,
        edges: vec![EdgeSource::new("links", Direction::Outbound)],
        min_confidence: None,
        path_decay: 1.0,
        unique_vertices: Default::default(),
        target: None,
    };
    for width in [4, 8] {
        let backend = NativeBackend::new();
        runtime.block_on(layered(&backend, width));
        let mut times = Vec::new();
        let (mut bytes, mut allocations, mut paths) = (0, 0, 0);
        for _ in 0..RUNS {
            let (count, total) = (
                ALLOCATIONS.load(Ordering::Relaxed),
                ALLOCATED.load(Ordering::Relaxed),
            );
            let started = Instant::now();
            let result = runtime
                .block_on(backend.traverse("v/start", &opts))
                .unwrap();
            times.push(started.elapsed().as_secs_f64() * 1000.0);
            allocations = ALLOCATIONS.load(Ordering::Relaxed) - count;
            bytes = ALLOCATED.load(Ordering::Relaxed) - total;
            paths = result.len();
        }
        times.sort_by(f64::total_cmp);
        println!(
            "width {width:>2}: {paths:>5} paths over {:>2} vertices: {:>12} bytes, {:>8} allocations, median {:>8.2} ms",
            LAYERS * width + 1,
            bytes,
            allocations,
            times[RUNS / 2],
        );
    }
}
