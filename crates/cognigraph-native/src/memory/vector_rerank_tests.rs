//! What the last step of a sidecar search reads: the vector of each candidate
//! once, and the documents that it returns.

use std::sync::atomic::Ordering;

use cognigraph_core::{CollectionType, GraphBackend, VectorSearchOpts};
use serde_json::json;
use uuid::Uuid;

use super::super::{NativeBackend, StorageMode, VectorMode};

const DOCS: usize = 60;

async fn paged_backend(dir: &std::path::Path) -> NativeBackend {
    // No document cache, so every row the search returns comes from the store.
    let backend = NativeBackend::open_with_modes(
        dir.join("store.redb"),
        VectorMode::Sidecar,
        StorageMode::Paged,
        0,
    )
    .unwrap();
    backend
        .ensure_collection("vecs", CollectionType::Document)
        .await
        .unwrap();
    let docs = (0..DOCS)
        .map(|i| {
            let angle = i as f64 / DOCS as f64;
            json!({"_key": format!("v{i:03}"), "embedding": [1.0, angle, 1.0 - angle]})
        })
        .collect();
    backend.bulk_insert("vecs", docs).unwrap();
    backend
}

#[tokio::test]
async fn paged_re_rank_reads_each_candidate_vector_once() {
    let dir = std::env::temp_dir().join(format!("cg-vector-rerank-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let backend = paged_backend(&dir).await;
    let opts = VectorSearchOpts {
        threshold: None,
        limit: 5,
        model_name: None,
        filter: Vec::new(),
    };
    // Opens the sidecar; the measured search below scans it as is.
    backend
        .vector_search("vecs", &[1.0, 0.5, 0.5], &opts)
        .await
        .unwrap();

    let store = backend.require_store().unwrap();
    let counted = [&store.vector_reads, &store.row_reads];
    let before = counted.map(|count| count.load(Ordering::SeqCst));
    let hits = backend
        .vector_search("vecs", &[1.0, 0.2, 0.8], &opts)
        .await
        .unwrap();
    let after = counted.map(|count| count.load(Ordering::SeqCst));
    let reads = [after[0] - before[0], after[1] - before[1]];

    assert_eq!(hits.len(), 5);
    assert!(
        hits.iter()
            .all(|hit| hit.document.get("embedding").is_none())
    );
    // Stage 1 keeps max(4 x limit, 32) = 32 of the 60 rows.
    assert_eq!(reads, [32, 5], "vectors and documents read");
    drop(backend);
    let _ = std::fs::remove_dir_all(&dir);
}
