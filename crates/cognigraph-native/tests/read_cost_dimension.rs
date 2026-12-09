//! What a whole-document read allocates does not depend on the length of
//! the document's stored vector, because the vector is not copied into the
//! result: a point read and a text search's hits cost the same for a vector
//! of 8 components and one of 4096. Counted on the reading thread with a
//! counting allocator, after a warm-up that builds the text index.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::json;

struct Counting;

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATED.try_with(|bytes| bytes.set(bytes.get() + layout.size()));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCATED.try_with(|bytes| bytes.set(bytes.get() + new_size));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocated() -> usize {
    ALLOCATED.with(Cell::get)
}

/// Bytes the reading thread allocates for one point read and one text
/// search over documents whose vectors have `dimension` components.
async fn read_cost(backend: &NativeBackend, dimension: usize) -> (usize, usize) {
    let collection = format!("d{dimension}");
    for i in 0..20 {
        let embedding: Vec<f64> = (0..dimension).map(|c| ((i + c) % 7) as f64 + 0.5).collect();
        backend
            .create_document(
                &collection,
                json!({"_key": format!("k{i:02}"), "text": "shared words here", "embedding": embedding}),
            )
            .await
            .unwrap();
    }
    let fields = ["text".to_string()];
    // Warm up: the text index is built once, outside the count.
    backend
        .text_search(&collection, "words", &fields, 10)
        .await
        .unwrap();
    backend.get_document(&collection, "k00").await.unwrap();

    let before = allocated();
    let doc = backend.get_document(&collection, "k00").await.unwrap();
    let point = allocated() - before;
    assert!(doc.is_some());
    let before = allocated();
    let hits = backend
        .text_search(&collection, "words", &fields, 10)
        .await
        .unwrap();
    let text = allocated() - before;
    assert_eq!(hits.len(), 10);
    (point, text)
}

/// One copied vector of 4096 components: 32 KiB as `f64`s, more as JSON.
const COPIED_VECTOR: usize = 4096 * std::mem::size_of::<f64>();

fn assert_flat(what: &str, small: usize, large: usize) {
    // The text index writer runs two indexing threads, and which of them
    // takes which document depends on timing, so each collection's index has
    // one or two segments. A search allocates about 3.3 KB per segment
    // whatever the vector length. A quarter of one copied vector covers that
    // and a few hundred bytes of other noise, and a single copied vector
    // still fails.
    assert!(
        large.abs_diff(small) < COPIED_VECTOR / 4,
        "{what}: {small} bytes at 8 components, {large} at 4096"
    );
}

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn whole_document_reads_cost_the_same_for_any_vector_length() {
    let dir = TempDir(std::env::temp_dir().join(format!("cg-readcost-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&dir.0).unwrap();
    for (mode, backend) in [
        ("memory", NativeBackend::new()),
        (
            "resident-embedded",
            NativeBackend::open(dir.0.join("s.redb")).unwrap(),
        ),
    ] {
        let (point_small, text_small) = read_cost(&backend, 8).await;
        let (point_large, text_large) = read_cost(&backend, 4096).await;
        assert_flat(&format!("{mode} point read"), point_small, point_large);
        assert_flat(&format!("{mode} text hits"), text_small, text_large);
    }
}
