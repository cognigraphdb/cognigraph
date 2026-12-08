//! Replacing a large document allocates one copy of it beyond the one the
//! caller gives (the given document becomes the stored one; the copy is
//! returned), plus its serialised bytes in a persistent store, in every
//! storage mode. The returned document is the stored one.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

struct Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn grew(bytes: usize) {
    let _ = LIVE.try_with(|live| {
        let now = live.get() + bytes as isize;
        live.set(now);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
    });
}

fn shrank(bytes: usize) {
    let _ = LIVE.try_with(|live| live.set(live.get() - bytes as isize));
}

// SAFETY: every call forwards to the system allocator unchanged; only this
// thread's byte counts are added.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            grew(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            grew(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
        shrank(layout.size());
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = unsafe { System.realloc(pointer, layout, new_size) };
        if !moved.is_null() {
            if new_size > layout.size() {
                grew(new_size - layout.size());
            } else {
                shrank(layout.size() - new_size);
            }
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The most heap bytes this thread held at once during `work`, above the
/// level when it started.
fn thread_peak<R>(work: impl FnOnce() -> R) -> (R, usize) {
    let start = LIVE.with(Cell::get);
    PEAK.with(|peak| peak.set(start));
    let result = work();
    (result, (PEAK.with(Cell::get) - start).max(0) as usize)
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-replace-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    match mode {
        "memory" => NativeBackend::new(),
        "resident-embedded" => NativeBackend::open(&path).unwrap(),
        "resident-sidecar" => {
            NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Resident, 0)
                .unwrap()
        }
        "paged-sidecar" => {
            NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
                .unwrap()
        }
        other => panic!("{other}"),
    }
}

fn large_document() -> Value {
    let rows = (0..20_000)
        .map(|index| {
            json!({
                "source": format!("supplier-{index}"),
                "relation": "SUPPLIES",
                "target": format!("customer-{index}"),
                "evidence_chunk_id": format!("chunk-{index:06}"),
            })
        })
        .collect::<Vec<_>>();
    json!({"status": "succeeded", "rows": rows})
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
}

#[test]
fn a_replace_allocates_one_copy_of_the_document() {
    for mode in [
        "memory",
        "resident-embedded",
        "resident-sidecar",
        "paged-sidecar",
    ] {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        runtime().block_on(async {
            backend
                .ensure_collection("jobs", CollectionType::Document)
                .await
                .unwrap();
            backend
                .create_document("jobs", json!({"_key": "job", "status": "queued"}))
                .await
                .unwrap();
        });
        let document = large_document();
        let (copy, tree) = thread_peak(|| document.clone());
        drop(copy);
        let (replaced, peak) = thread_peak(|| {
            runtime()
                .block_on(backend.replace_document("jobs", "job", document))
                .unwrap()
        });
        // Three quarters of a document covers the serialised bytes; a
        // second copy does not fit in it.
        assert!(
            peak < tree + tree * 3 / 4,
            "{mode}: the replace allocated {peak} bytes at once; one document is {tree} bytes"
        );
        let stored = runtime()
            .block_on(backend.get_document("jobs", "job"))
            .unwrap()
            .unwrap();
        assert_eq!(replaced, stored, "{mode}");
        assert_eq!(replaced["rows"].as_array().unwrap().len(), 20_000, "{mode}");
        assert_eq!(replaced["_key"], "job", "{mode}");
    }
}
