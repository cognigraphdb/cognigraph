//! Resident heap held by embedded documents, measured with a live-bytes
//! counting allocator: N documents of a short text and a d-component
//! embedding, loaded in memory and reopened from a store, before and after
//! the first vector search builds the quantized index. Run with
//! `cargo test -p cognigraph-native --test resident_memory -- --ignored --nocapture`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

use cognigraph_core::{CollectionType, GraphBackend, VectorSearchOpts};
use cognigraph_native::NativeBackend;
use serde_json::json;

struct Counting;
static LIVE: AtomicIsize = AtomicIsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LIVE.fetch_add(
            new_size as isize - layout.size() as isize,
            Ordering::Relaxed,
        );
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const N: usize = 20_000;
const D: usize = 384;

fn mib(bytes: isize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn vector(i: usize) -> Vec<f64> {
    (0..D)
        .map(|c| (((i * 31 + c * 17) % 1000) as f64) / 1000.0 - 0.5)
        .collect()
}

async fn fill(backend: &NativeBackend) {
    let docs: Vec<_> = (0..N)
        .map(|i| json!({"_key": format!("k{i:06}"), "text": format!("document {i} text"), "embedding": vector(i)}))
        .collect();
    backend
        .ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    backend.bulk_insert("docs", docs).unwrap();
}

async fn search(backend: &NativeBackend) {
    let opts = VectorSearchOpts {
        threshold: None,
        limit: 10,
        model_name: None,
        filter: Vec::new(),
    };
    assert_eq!(
        backend
            .vector_search("docs", &vector(7), &opts)
            .await
            .unwrap()
            .len(),
        10
    );
}

#[tokio::test(flavor = "current_thread")]
#[ignore]
async fn resident_memory_of_embedded_documents() {
    let base = LIVE.load(Ordering::SeqCst);
    let memory = NativeBackend::new();
    fill(&memory).await;
    let loaded = LIVE.load(Ordering::SeqCst) - base;
    search(&memory).await;
    let searched = LIVE.load(Ordering::SeqCst) - base;
    println!(
        "memory: N={N} d={D} after load {:.1} MiB, after first vector search {:.1} MiB",
        mib(loaded),
        mib(searched)
    );
    drop(memory);

    let dir = std::env::temp_dir().join(format!("cg-resmem-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.redb");
    {
        let backend = NativeBackend::open(&path).unwrap();
        fill(&backend).await;
    }
    let base = LIVE.load(Ordering::SeqCst);
    let reopened = NativeBackend::open(&path).unwrap();
    let loaded = LIVE.load(Ordering::SeqCst) - base;
    search(&reopened).await;
    let searched = LIVE.load(Ordering::SeqCst) - base;
    println!(
        "reopened resident store: N={N} d={D} after open {:.1} MiB, after first vector search {:.1} MiB",
        mib(loaded),
        mib(searched)
    );
    drop(reopened);
    let _ = std::fs::remove_dir_all(&dir);
}
