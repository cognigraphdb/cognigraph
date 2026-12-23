//! A collection whose embeddings have different lengths, or are empty, is
//! searched in every vector mode as in embedded mode: a query finds the rows
//! of its own length, before and after the sidecar is rebuilt, and a length
//! no row has is refused naming the stored lengths.

use std::collections::BTreeSet;

use cognigraph_core::{CogniGraphError, CollectionType, GraphBackend, VectorSearchOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-mixed-dims-{}",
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

const MODES: [&str; 3] = ["resident-embedded", "resident-sidecar", "paged-sidecar"];

fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    match mode {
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

fn opts() -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit: 10,
        model_name: None,
        filter: Vec::new(),
    }
}

async fn found(backend: &NativeBackend, query: &[f64], context: &str) -> BTreeSet<String> {
    backend
        .vector_search("vecs", query, &opts())
        .await
        .unwrap_or_else(|error| {
            panic!(
                "{context}: search of length {} failed: {error}",
                query.len()
            )
        })
        .iter()
        .map(|hit| hit.document["_key"].as_str().unwrap().to_owned())
        .collect()
}

fn set(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|key| key.to_string()).collect()
}

async fn write(backend: &NativeBackend, key: &str, embedding: serde_json::Value) {
    backend
        .create_document("vecs", json!({"_key": key, "embedding": embedding}))
        .await
        .unwrap();
}

/// Every length answers with its own rows; a length nobody has is refused.
async fn answers(backend: &NativeBackend, context: &str, three: &[&str], late: bool) {
    assert_eq!(
        found(backend, &[1.0, 0.0, 0.0], context).await,
        set(three),
        "{context}"
    );
    assert_eq!(
        found(backend, &[0.0, 0.0, 0.0, 0.0, 1.0], context).await,
        set(&["0wide"]),
        "{context}"
    );
    if late {
        assert_eq!(
            found(backend, &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0], context).await,
            set(&["late"]),
            "{context}"
        );
    }
    let refused = backend
        .vector_search("vecs", &[1.0, 0.0, 0.0, 0.0], &opts())
        .await;
    assert!(
        matches!(&refused, Err(CogniGraphError::ValidationError(message)) if message.contains("dimension 3")),
        "{context}: a length no row has must be refused naming the stored ones, got {refused:?}"
    );
}

#[tokio::test]
async fn mixed_and_empty_embeddings_leave_every_length_searchable() {
    for mode in MODES {
        let dir = TempDir::new();
        {
            let backend = open(&dir, mode);
            backend
                .ensure_collection("vecs", CollectionType::Document)
                .await
                .unwrap();
            // The odd row sorts first in key order.
            write(&backend, "0wide", json!([0.0, 0.0, 0.0, 0.0, 1.0])).await;
            write(&backend, "a", json!([1.0, 0.0, 0.0])).await;
            write(&backend, "b", json!([0.0, 1.0, 0.0])).await;
            write(&backend, "c", json!([1.0, 1.0, 0.0])).await;
            write(&backend, "empty", json!([])).await;
            answers(
                &backend,
                &format!("{mode} first build"),
                &["a", "b", "c"],
                false,
            )
            .await;

            // Written after the sidecar was built.
            write(&backend, "late", json!([0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0])).await;
            write(&backend, "a2", json!([1.0, 0.0, 0.0])).await;
            write(&backend, "empty2", json!([])).await;
            answers(
                &backend,
                &format!("{mode} after writes"),
                &["a", "a2", "b", "c"],
                true,
            )
            .await;
        }
        let backend = open(&dir, mode);
        answers(
            &backend,
            &format!("{mode} rebuilt"),
            &["a", "a2", "b", "c"],
            true,
        )
        .await;

        // Replacing an odd row with a conforming one, and the reverse.
        backend
            .replace_document("vecs", "0wide", json!({"embedding": [0.0, 0.0, 1.0]}))
            .await
            .unwrap();
        backend
            .replace_document("vecs", "b", json!({"embedding": [0.0, 0.0, 0.0, 0.0, 1.0]}))
            .await
            .unwrap();
        assert_eq!(
            found(&backend, &[1.0, 0.0, 0.0], mode).await,
            set(&["0wide", "a", "a2", "c"]),
            "{mode} after replacing"
        );
        assert_eq!(
            found(&backend, &[0.0, 0.0, 0.0, 0.0, 1.0], mode).await,
            set(&["b"]),
            "{mode} after replacing"
        );
    }
}

#[tokio::test]
async fn an_odd_write_into_a_built_sidecar_keeps_the_collection_searchable() {
    for mode in MODES {
        let dir = TempDir::new();
        {
            let backend = open(&dir, mode);
            backend
                .ensure_collection("vecs", CollectionType::Document)
                .await
                .unwrap();
            write(&backend, "a", json!([1.0, 0.0, 0.0])).await;
            write(&backend, "b", json!([0.0, 1.0, 0.0])).await;
            assert_eq!(
                found(&backend, &[1.0, 0.0, 0.0], mode).await,
                set(&["a", "b"])
            );
            write(&backend, "wide", json!([0.0, 0.0, 0.0, 0.0, 1.0])).await;
            write(&backend, "empty", json!([])).await;
            assert_eq!(
                found(&backend, &[1.0, 0.0, 0.0], mode).await,
                set(&["a", "b"]),
                "{mode} after the odd writes"
            );
            assert_eq!(
                found(&backend, &[0.0, 0.0, 0.0, 0.0, 1.0], mode).await,
                set(&["wide"]),
                "{mode} after the odd writes"
            );
        }
        let backend = open(&dir, mode);
        assert_eq!(
            found(&backend, &[1.0, 0.0, 0.0], mode).await,
            set(&["a", "b"]),
            "{mode} rebuilt"
        );
        assert_eq!(
            found(&backend, &[0.0, 0.0, 0.0, 0.0, 1.0], mode).await,
            set(&["wide"]),
            "{mode} rebuilt"
        );
    }
}

/// The first stage keeps max(4 x limit, 32) candidates. Rows of another
/// length, or rows a later write replaced, must not take those places.
#[tokio::test]
async fn rows_of_another_length_or_replaced_rows_do_not_crowd_out_the_answer() {
    let limit_one = VectorSearchOpts {
        threshold: None,
        limit: 1,
        model_name: None,
        filter: Vec::new(),
    };
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        backend
            .ensure_collection("vecs", CollectionType::Document)
            .await
            .unwrap();
        // 50 rows of length 3 (the file's length) whose first components
        // match the query, 40 of length 5 that match it exactly, and the
        // answer: one length-5 row that matches less well.
        let mut docs: Vec<serde_json::Value> = (0..50)
            .map(|i| json!({"_key": format!("three{i:02}"), "embedding": [1.0, 0.0, 0.0]}))
            .collect();
        docs.extend((0..40).map(
            |i| json!({"_key": format!("five{i:02}"), "embedding": [1.0, 0.0, 0.0, 0.0, 0.0]}),
        ));
        docs.push(json!({"_key": "answer", "embedding": [1.0, 0.0, 0.0, 0.0, 1.0]}));
        backend.bulk_insert("vecs", docs).unwrap();
        let query = [1.0, 0.0, 0.0, 0.0, 0.0];
        let first = backend
            .vector_search("vecs", &query, &limit_one)
            .await
            .unwrap();
        assert_eq!(first[0].document["_key"], "five00", "{mode}");

        // The 40 exact matches become length 3; the answer is the best row
        // of length 5 left.
        for i in 0..40 {
            backend
                .replace_document(
                    "vecs",
                    &format!("five{i:02}"),
                    json!({"embedding": [1.0, 0.0, 0.0]}),
                )
                .await
                .unwrap();
        }
        let hits = backend
            .vector_search("vecs", &query, &limit_one)
            .await
            .unwrap();
        let keys: Vec<_> = hits
            .iter()
            .map(|hit| hit.document["_key"].clone())
            .collect();
        assert_eq!(keys, [json!("answer")], "{mode}");
    }
}
