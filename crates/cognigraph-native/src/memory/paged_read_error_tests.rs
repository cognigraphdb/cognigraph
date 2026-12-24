//! A row that cannot be read fails the operation that needs it. Only a row
//! that does not exist is skipped (a dangling edge's vertex placeholder).

use cognigraph_core::{CollectionType, GraphBackend, TraversalOpts, VectorSearchOpts};
use serde_json::{Value, json};
use uuid::Uuid;

use super::super::{NativeBackend, StorageMode, VectorMode};

struct Dir(std::path::PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-read-error-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// No document cache, so every read reaches the store.
    fn open(&self, storage: StorageMode) -> NativeBackend {
        NativeBackend::open_with_modes(self.0.join("store.redb"), VectorMode::Sidecar, storage, 0)
            .unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fail_row(backend: &NativeBackend, collection: &str, key: &str) {
    *backend.require_store().unwrap().failing_row.lock().unwrap() =
        Some((collection.to_string(), key.to_string()));
}

fn heal(backend: &NativeBackend) {
    *backend.require_store().unwrap().failing_row.lock().unwrap() = None;
}

fn injected(error: impl std::fmt::Display, row: &str) {
    let message = error.to_string();
    assert!(
        message.contains(&format!("injected read failure for {row}")),
        "unexpected error: {message}"
    );
}

fn traversal(depth: u32) -> TraversalOpts {
    serde_json::from_value(json!({"edges": [{"collection": "links"}], "max_depth": depth})).unwrap()
}

#[tokio::test]
async fn an_unreadable_edge_row_fails_an_upsert_instead_of_duplicating_it() {
    let dir = Dir::new();
    let second_key = {
        let backend = dir.open(StorageMode::Paged);
        backend
            .upsert_edge("links", "people/a", "people/b", "knows", json!({}))
            .await
            .unwrap();
        let second = backend
            .upsert_edge("links", "people/b", "people/a", "knows", json!({}))
            .await
            .unwrap();
        second["_key"].as_str().unwrap().to_string()
    };
    // A fresh open has no triple index; the upsert must build it.
    let backend = dir.open(StorageMode::Paged);
    fail_row(&backend, "links", &second_key);
    let error = backend
        .upsert_edge("links", "people/a", "people/b", "knows", json!({"w": 2}))
        .await
        .unwrap_err();
    injected(error, &format!("links/{second_key}"));
    heal(&backend);
    let store = backend.require_store().unwrap();
    assert_eq!(store.scan_collection("links").unwrap().len(), 2);
    // Readable again, the same upsert updates the existing edge.
    backend
        .upsert_edge("links", "people/a", "people/b", "knows", json!({"w": 2}))
        .await
        .unwrap();
    assert_eq!(store.scan_collection("links").unwrap().len(), 2);
}

#[tokio::test]
async fn an_unreadable_text_hit_fails_the_search() {
    let dir = Dir::new();
    let backend = dir.open(StorageMode::Paged);
    backend
        .ensure_collection("notes", CollectionType::Document)
        .await
        .unwrap();
    backend
        .bulk_insert(
            "notes",
            vec![
                json!({"_key": "n1", "body": "storage engines"}),
                json!({"_key": "n2", "body": "storage tiers"}),
            ],
        )
        .unwrap();
    let fields = vec!["body".to_string()];
    let hits = backend
        .text_search("notes", "storage", &fields, 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    // The index is built; only the hit's row read can fail now.
    fail_row(&backend, "notes", "n2");
    let error = backend
        .text_search("notes", "storage", &fields, 10)
        .await
        .unwrap_err();
    injected(error, "notes/n2");
}

async fn vectors(backend: &NativeBackend) {
    backend
        .ensure_collection("vecs", CollectionType::Document)
        .await
        .unwrap();
    backend
        .bulk_insert(
            "vecs",
            vec![
                json!({"_key": "v1", "embedding": [1.0, 0.0]}),
                json!({"_key": "v2", "embedding": [0.9, 0.1]}),
                json!({"_key": "v3", "embedding": [0.0, 1.0]}),
            ],
        )
        .unwrap();
}

async fn vector_search_fails_on_an_unreadable_candidate(storage: StorageMode) {
    let dir = Dir::new();
    let backend = dir.open(storage);
    vectors(&backend).await;
    let opts = VectorSearchOpts {
        threshold: None,
        limit: 3,
        model_name: None,
        filter: Vec::new(),
    };
    let hits = backend
        .vector_search("vecs", &[1.0, 0.0], &opts)
        .await
        .unwrap();
    assert_eq!(hits.len(), 3);
    fail_row(&backend, "vecs", "v2");
    let error = backend
        .vector_search("vecs", &[1.0, 0.0], &opts)
        .await
        .unwrap_err();
    injected(error, "vecs/v2");
}

#[tokio::test]
async fn an_unreadable_vector_candidate_fails_a_paged_search() {
    vector_search_fails_on_an_unreadable_candidate(StorageMode::Paged).await;
}

#[tokio::test]
async fn an_unreadable_vector_row_fails_a_resident_sidecar_search() {
    vector_search_fails_on_an_unreadable_candidate(StorageMode::Resident).await;
}

#[tokio::test]
async fn an_unreadable_vertex_fails_a_paged_traversal_and_a_missing_one_does_not() {
    let dir = Dir::new();
    let backend = dir.open(StorageMode::Paged);
    backend
        .ensure_collection("people", CollectionType::Document)
        .await
        .unwrap();
    backend
        .bulk_insert(
            "people",
            vec![
                json!({"_key": "a", "name": "A"}),
                json!({"_key": "b", "name": "B"}),
            ],
        )
        .unwrap();
    for to in ["people/b", "people/ghost"] {
        backend
            .upsert_edge("links", "people/a", to, "knows", json!({}))
            .await
            .unwrap();
    }
    let paths = backend.traverse("people/a", &traversal(1)).await.unwrap();
    let ends: Vec<Value> = paths
        .iter()
        .filter_map(|path| path.vertices.last().map(|v| (**v).clone()))
        .collect();
    assert!(ends.contains(&json!({"_id": "people/ghost"})), "{ends:?}");
    assert!(ends.iter().any(|v| v.get("name") == Some(&json!("B"))));

    fail_row(&backend, "people", "b");
    let error = backend
        .traverse("people/a", &traversal(1))
        .await
        .unwrap_err();
    injected(error, "people/b");
}
