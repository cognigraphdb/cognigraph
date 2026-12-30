//! A write that does not change a document's vector leaves it as it is, and
//! every search and export finds it as before, in every storage mode and after
//! the store is opened again.

use cognigraph_core::{BatchOp, CollectionType, GraphBackend, VectorSearchOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};
use uuid::Uuid;

struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MODES: [(VectorMode, StorageMode); 3] = [
    (VectorMode::Embedded, StorageMode::Resident),
    (VectorMode::Sidecar, StorageMode::Resident),
    (VectorMode::Sidecar, StorageMode::Paged),
];

/// The keys and scores of a search among the vectors of `model`.
async fn search(backend: &NativeBackend, model: Option<&str>) -> Vec<(String, f64)> {
    let opts = VectorSearchOpts {
        threshold: None,
        limit: 40,
        model_name: model.map(str::to_string),
        filter: Vec::new(),
    };
    let hits = backend.vector_search("docs", &[0.9, 0.3, 0.1], &opts).await;
    let found = hits.unwrap().into_iter().map(|hit| {
        let key = hit.document["_key"].as_str().unwrap().to_string();
        (key, hit.score)
    });
    found.collect()
}

/// The embeddings of an export, by the key of their document.
async fn exported(backend: &NativeBackend) -> Vec<(String, Value)> {
    let snapshot = backend.export_snapshot().await.unwrap();
    let docs = &snapshot["collections"]["docs"]["documents"];
    let docs = docs.as_object().unwrap().iter();
    docs.map(|(key, doc)| (key.clone(), doc["embedding"].clone()))
        .collect()
}

#[tokio::test]
async fn searches_and_exports_find_a_kept_vector_as_it_was() {
    for (vectors, storage) in MODES {
        let dir = Dir(std::env::temp_dir().join(format!("cg-kept-vectors-{}", Uuid::new_v4())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let open = || {
            let path = dir.0.join("store.redb");
            NativeBackend::open_with_modes(path, vectors, storage, 0).unwrap()
        };
        let backend = open();
        let made = backend.ensure_collection("docs", CollectionType::Document);
        made.await.unwrap();
        let docs = (0..30).map(|i| {
            let vector = json!([1.0 - i as f64 / 40.0, i as f64 / 7.0, i]);
            json!({"_key": format!("d{i:02}"), "embedding": vector, "model_name": "old"})
        });
        backend.bulk_insert("docs", docs.collect()).unwrap();
        let context = format!("{vectors:?} {storage:?}");
        // The vector file is built here, and the writes come after it.
        let before = search(&backend, Some("old")).await;
        assert_eq!(before.len(), 30, "{context}");
        let whole = exported(&backend).await;

        for i in 0..30 {
            let key = format!("d{i:02}");
            let renamed = json!({"model_name": "new", "seen": i});
            match i % 3 {
                0 => {
                    let update = backend.update_document("docs", &key, renamed);
                    assert_eq!(update.await.unwrap()["_vector"], json!({"dimension": 3}));
                }
                1 => {
                    let mut doc = backend.get_document("docs", &key).await.unwrap().unwrap();
                    doc["model_name"] = json!("new");
                    backend.replace_document("docs", &key, doc).await.unwrap();
                }
                _ => {
                    let op = BatchOp::Update {
                        collection: "docs".into(),
                        key,
                        merge: renamed,
                    };
                    backend.execute_batch(vec![op]).await.unwrap();
                }
            }
        }
        let check = async |backend: &NativeBackend, when: &str| {
            let context = format!("{context}, {when}");
            assert_eq!(search(backend, Some("new")).await, before, "{context}");
            assert_eq!(search(backend, Some("old")).await, [], "{context}");
            assert_eq!(exported(backend).await, whole, "{context}");
        };
        check(&backend, "at once").await;
        drop(backend);
        check(&open(), "opened again").await;
    }
}
