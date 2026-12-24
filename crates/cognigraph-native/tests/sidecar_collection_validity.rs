//! A vector sidecar belongs to one collection: writes to other collections
//! leave it current, every write to its own collection reaches it (edges
//! included), and a store reopened on the same data reuses it.

use cognigraph_core::{CollectionType, GraphBackend, VectorSearchOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-sidecar-validity-{}",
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

const MODES: [StorageMode; 2] = [StorageMode::Resident, StorageMode::Paged];

fn open(dir: &TempDir, storage: StorageMode) -> NativeBackend {
    NativeBackend::open_with_modes(dir.0.join("store.redb"), VectorMode::Sidecar, storage, 4096)
        .unwrap()
}

fn opts(limit: usize) -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit,
        model_name: None,
        filter: Vec::new(),
    }
}

async fn top_key(backend: &NativeBackend, collection: &str, query: &[f64]) -> String {
    let hits = backend
        .vector_search(collection, query, &opts(1))
        .await
        .unwrap();
    hits[0].document["_key"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn writes_to_another_collection_leave_a_sidecar_current() {
    for storage in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, storage);
        for (key, embedding) in [("x", [1.0, 0.0]), ("y", [0.0, 1.0])] {
            backend
                .create_document("a", json!({"_key": key, "embedding": embedding}))
                .await
                .unwrap();
        }
        backend
            .ensure_collection("b", CollectionType::Document)
            .await
            .unwrap();
        assert_eq!(top_key(&backend, "a", &[1.0, 0.0]).await, "x");
        assert_eq!(backend.sidecar_rebuild_count(), 1, "{storage:?}");

        for i in 0..5 {
            backend
                .create_document("b", json!({"_key": format!("b{i}"), "n": i}))
                .await
                .unwrap();
            backend
                .update_document("b", &format!("b{i}"), json!({"n": i + 1}))
                .await
                .unwrap();
            backend
                .create_edge("e", json!({"_from": "b/b0", "_to": "b/b1"}))
                .await
                .unwrap();
            assert_eq!(top_key(&backend, "a", &[0.0, 1.0]).await, "y");
        }
        // A write to the searched collection still reaches it through the delta.
        backend
            .create_document("a", json!({"_key": "z", "embedding": [-1.0, 0.0]}))
            .await
            .unwrap();
        assert_eq!(top_key(&backend, "a", &[-1.0, 0.0]).await, "z");
        assert_eq!(
            backend.sidecar_rebuild_count(),
            1,
            "{storage:?}: writes elsewhere rebuilt the sidecar of `a`"
        );
    }
}

#[tokio::test]
async fn an_edge_written_with_an_embedding_is_found_after_later_writes() {
    for storage in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, storage);
        backend
            .create_edge(
                "e",
                json!({"_key": "old", "_from": "v/1", "_to": "v/2", "embedding": [1.0, 0.0]}),
            )
            .await
            .unwrap();
        assert_eq!(top_key(&backend, "e", &[1.0, 0.0]).await, "old");

        backend
            .create_edge(
                "e",
                json!({"_key": "created", "_from": "v/2", "_to": "v/3", "embedding": [0.0, 1.0]}),
            )
            .await
            .unwrap();
        let upserted = backend
            .upsert_edge(
                "e",
                "v/3",
                "v/4",
                "cites",
                json!({"embedding": [-1.0, 0.0]}),
            )
            .await
            .unwrap();
        // A later document write to the same collection must not hide the
        // edges written before it.
        backend
            .update_document("e", "old", json!({"note": "touched"}))
            .await
            .unwrap();

        assert_eq!(
            top_key(&backend, "e", &[0.0, 1.0]).await,
            "created",
            "{storage:?}"
        );
        assert_eq!(
            top_key(&backend, "e", &[-1.0, 0.0]).await,
            upserted["_key"].as_str().unwrap(),
            "{storage:?}"
        );
    }
}

#[tokio::test]
async fn a_reopened_store_reuses_a_current_sidecar_with_every_length() {
    for storage in MODES {
        let dir = TempDir::new();
        {
            let backend = open(&dir, storage);
            for (key, embedding) in [
                ("x", json!([1.0, 0.0])),
                ("y", json!([0.0, 1.0])),
                ("w", json!([0.0, 0.0, 1.0])),
            ] {
                backend
                    .create_document(
                        "a",
                        json!({"_key": key, "embedding": embedding, "model_name": "m"}),
                    )
                    .await
                    .unwrap();
            }
            // The last commit touches another collection, so the store-wide
            // revision is not the one the sidecar of `a` was built at.
            backend
                .vector_search("a", &[1.0, 0.0], &opts(1))
                .await
                .unwrap();
            backend
                .create_document("b", json!({"_key": "late"}))
                .await
                .unwrap();
        }
        let backend = open(&dir, storage);
        assert_eq!(top_key(&backend, "a", &[0.0, 1.0]).await, "y");
        assert_eq!(top_key(&backend, "a", &[0.0, 0.0, 1.0]).await, "w");
        let filtered = backend
            .vector_search(
                "a",
                &[1.0, 0.0],
                &VectorSearchOpts {
                    threshold: None,
                    limit: 5,
                    model_name: Some("m".into()),
                    filter: Vec::new(),
                },
            )
            .await
            .unwrap();
        assert_eq!(filtered.len(), 2, "{storage:?}");
        assert_eq!(
            backend.sidecar_rebuild_count(),
            0,
            "{storage:?}: a current sidecar was rebuilt on reopen"
        );
    }
}

#[tokio::test]
async fn deleted_rows_do_not_crowd_out_live_ones() {
    for storage in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, storage);
        // Forty rows nearest the query, then one live row a little farther.
        for i in 0..40 {
            backend
                .create_document(
                    "a",
                    json!({"_key": format!("near{i:02}"), "embedding": [1.0, 0.001 * i as f64]}),
                )
                .await
                .unwrap();
        }
        backend
            .create_document("a", json!({"_key": "kept", "embedding": [1.0, 0.5]}))
            .await
            .unwrap();
        assert_eq!(top_key(&backend, "a", &[1.0, 0.0]).await, "near00");

        for i in 0..40 {
            backend
                .delete_document("a", &format!("near{i:02}"))
                .await
                .unwrap();
        }
        assert_eq!(
            top_key(&backend, "a", &[1.0, 0.0]).await,
            "kept",
            "{storage:?}"
        );
        assert_eq!(backend.sidecar_rebuild_count(), 1, "{storage:?}");
    }
}
