//! Vector search tie order in every vector mode: equal scores are ordered by
//! document key, across a stage-1 cut inside a run of ties; in sidecar mode
//! rows written since the sidecar was built (its delta) rank ahead of tied
//! built rows.

use cognigraph_core::{CollectionType, GraphBackend, VectorSearchOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};
use uuid::Uuid;

const TIED: usize = 3_000;

fn opts(limit: usize) -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit,
        model_name: None,
        filter: Vec::new(),
    }
}

async fn keys(backend: &NativeBackend, limit: usize) -> Vec<String> {
    backend
        .vector_search("vecs", &[1.0, 0.0, 0.0], &opts(limit))
        .await
        .unwrap()
        .iter()
        .map(|hit| hit.document["_key"].as_str().unwrap().to_owned())
        .collect()
}

/// `TIED` identical vectors written in reverse key order, and vectors that
/// score lower.
async fn seed(backend: &NativeBackend) {
    backend
        .ensure_collection("vecs", CollectionType::Document)
        .await
        .unwrap();
    let mut docs: Vec<Value> = (0..TIED)
        .rev()
        .map(|i| json!({"_key": format!("t{i:04}"), "embedding": [1.0, 0.0, 0.0]}))
        .collect();
    docs.extend(
        (0..TIED)
            .map(|i| json!({"_key": format!("a{i:04}"), "embedding": [0.5, 1.0 + i as f64, 0.0]})),
    );
    backend.bulk_insert("vecs", docs).unwrap();
}

fn expected(first: &[&str], from: usize, count: usize) -> Vec<String> {
    first
        .iter()
        .map(|key| key.to_string())
        .chain((from..from + count).map(|i| format!("t{i:04}")))
        .collect()
}

async fn check(backend: &NativeBackend, mode: &str) {
    seed(backend).await;
    assert_eq!(keys(backend, 5).await, expected(&[], 0, 5), "{mode}");
    // A stage-1 cut (max(4 x 50, 32) = 200) inside the tied run.
    assert_eq!(keys(backend, 50).await, expected(&[], 0, 50), "{mode}");

    // Tied vectors written after the first search: one under a key that
    // sorts first, one in the middle of the run and one after it.
    backend
        .create_document(
            "vecs",
            json!({"_key": "0late", "embedding": [2.0, 0.0, 0.0]}),
        )
        .await
        .unwrap();
    for key in ["zlate", "t0150x"] {
        backend
            .create_document("vecs", json!({"_key": key, "embedding": [1.0, 0.0, 0.0]}))
            .await
            .unwrap();
    }
    let wide = keys(backend, 160).await;
    if mode == "embedded" {
        // The index is rebuilt with the write: one run in key order.
        assert_eq!(keys(backend, 4).await, expected(&["0late"], 0, 3), "{mode}");
        assert_eq!(wide[0], "0late", "{mode}");
        assert_eq!(wide[151..153], ["t0150", "t0150x"], "{mode}");
        assert!(!wide.contains(&"zlate".to_string()), "{mode}");
    } else {
        // Rows written since the sidecar was built score their stage 1 from
        // the exact scale rather than the stored f32 one, so they rank ahead
        // of tied built rows, in key order among themselves.
        assert_eq!(
            keys(backend, 4).await,
            expected(&["0late", "t0150x", "zlate"], 0, 1),
            "{mode}"
        );
        assert_eq!(wide[..4], ["0late", "t0150x", "zlate", "t0000"], "{mode}");
        assert_eq!(wide[153..], expected(&[], 150, 7), "{mode}");
    }
}

#[tokio::test]
async fn embedded_mode_orders_ties_by_key() {
    check(&NativeBackend::new(), "embedded").await;
}

async fn persistent(storage: StorageMode, mode: &str) {
    let dir = std::env::temp_dir().join(format!("cg-vector-ties-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let backend = NativeBackend::open_with_modes(
        dir.join("store.redb"),
        VectorMode::Sidecar,
        storage,
        1024 * 1024,
    )
    .unwrap();
    check(&backend, mode).await;
    drop(backend);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn sidecar_resident_mode_orders_ties_by_key() {
    persistent(StorageMode::Resident, "sidecar resident").await;
}

#[tokio::test]
async fn sidecar_paged_mode_orders_ties_by_key() {
    persistent(StorageMode::Paged, "sidecar paged").await;
}
