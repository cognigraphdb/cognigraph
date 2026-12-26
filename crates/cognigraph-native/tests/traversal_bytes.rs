//! A traversal is bounded by the bytes of the documents it returns as well as
//! by the paths it expands, in every storage mode.

use std::path::PathBuf;

use cognigraph_core::{
    CogniGraphError, CollectionType, Direction, EdgeSource, GraphBackend, MAX_TRAVERSAL_BYTES,
    TraversalOpts,
};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

const MIB: usize = 1 << 20;

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-traversal-bytes-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn open(&self, mode: StorageMode) -> NativeBackend {
        NativeBackend::open_with_modes(self.0.join("data.redb"), VectorMode::Sidecar, mode, 8 << 20)
            .unwrap()
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn depth_one() -> TraversalOpts {
    TraversalOpts {
        max_depth: 1,
        min_depth: 1,
        edges: vec![EdgeSource::new("links", Direction::Outbound)],
        min_confidence: None,
        path_decay: 1.0,
        unique_vertices: Default::default(),
        target: None,
    }
}

/// A start vertex of about 1 MiB linked to `leaves` small vertices: every
/// path of depth one carries the start vertex, so the result holds about
/// `leaves` MiB of documents while expanding only `leaves` paths.
async fn heavy_star(backend: &NativeBackend, leaves: usize) {
    backend
        .ensure_collection("v", CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection("links", CollectionType::Edge)
        .await
        .unwrap();
    backend
        .create_document("v", json!({"_key": "hub", "text": "x".repeat(MIB)}))
        .await
        .unwrap();
    for i in 0..leaves {
        backend
            .create_document("v", json!({"_key": format!("leaf{i:03}")}))
            .await
            .unwrap();
        backend
            .create_edge(
                "links",
                json!({"_from": "v/hub", "_to": format!("v/leaf{i:03}")}),
            )
            .await
            .unwrap();
    }
}

async fn bytes_budget_holds(backend: &NativeBackend, mode: &str) {
    let under = MAX_TRAVERSAL_BYTES / MIB - 4;
    heavy_star(backend, under).await;
    let paths = backend.traverse("v/hub", &depth_one()).await.unwrap();
    assert_eq!(paths.len(), under, "{mode}: under the byte budget");

    for i in under..under + 8 {
        backend
            .create_document("v", json!({"_key": format!("leaf{i:03}")}))
            .await
            .unwrap();
        backend
            .create_edge(
                "links",
                json!({"_from": "v/hub", "_to": format!("v/leaf{i:03}")}),
            )
            .await
            .unwrap();
    }
    match backend.traverse("v/hub", &depth_one()).await {
        Err(CogniGraphError::ValidationError(message)) => {
            assert!(message.contains("`v/hub`"), "{mode}: {message}");
            assert!(message.contains("MiB of documents"), "{mode}: {message}");
        }
        Err(other) => panic!("{mode}: expected a validation error, got {other}"),
        Ok(paths) => panic!(
            "{mode}: {} paths returned past the byte budget",
            paths.len()
        ),
    }
}

#[tokio::test]
async fn in_memory_traversal_is_refused_past_the_byte_budget() {
    bytes_budget_holds(&NativeBackend::new(), "in memory").await;
}

#[tokio::test]
async fn resident_traversal_is_refused_past_the_byte_budget() {
    let dir = TempDir::new();
    bytes_budget_holds(&dir.open(StorageMode::Resident), "resident").await;
}

#[tokio::test]
async fn paged_traversal_is_refused_past_the_byte_budget() {
    let dir = TempDir::new();
    bytes_budget_holds(&dir.open(StorageMode::Paged), "paged").await;
}
