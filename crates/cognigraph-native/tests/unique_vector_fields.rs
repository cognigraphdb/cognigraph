//! An index over the `embedding` field holds the same entries in every
//! storage mode. Resident modes keep the vector beside the document rather
//! than in it, so an index built over existing rows must read each row in
//! its stored form, as every write does; otherwise a unique constraint
//! declared over an existing vector would miss it and admit a duplicate.

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionType, GraphBackend, IndexDef, IndexType,
};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-unique-vector-{}",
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

const MODES: [&str; 4] = [
    "in-memory",
    "resident-embedded",
    "resident-sidecar",
    "paged-sidecar",
];

fn open(path: &std::path::Path, mode: &str) -> NativeBackend {
    match mode {
        "in-memory" => NativeBackend::new(),
        "resident-embedded" => NativeBackend::open(path).unwrap(),
        "resident-sidecar" => {
            NativeBackend::open_with_modes(path, VectorMode::Sidecar, StorageMode::Resident, 0)
                .unwrap()
        }
        "paged-sidecar" => {
            NativeBackend::open_with_modes(path, VectorMode::Sidecar, StorageMode::Paged, 1024)
                .unwrap()
        }
        other => panic!("unknown mode {other}"),
    }
}

fn embedding_index(unique: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["embedding".into()],
        unique,
        sparse: true,
        name: Some("embedding_index".into()),
    }
}

fn is_violation<T: std::fmt::Debug>(result: &cognigraph_core::Result<T>) -> bool {
    matches!(result, Err(CogniGraphError::UniqueViolation { .. }))
}

async fn keys(backend: &NativeBackend) -> Vec<String> {
    let mut keys: Vec<String> = backend
        .list_documents("items", None, None)
        .await
        .unwrap()
        .iter()
        .map(|doc| doc["_key"].as_str().unwrap().to_string())
        .collect();
    keys.sort();
    keys
}

async fn with(backend: &NativeBackend, docs: &[Value]) {
    backend
        .ensure_collection("items", CollectionType::Document)
        .await
        .unwrap();
    for doc in docs {
        backend.create_document("items", doc.clone()).await.unwrap();
    }
}

#[tokio::test]
async fn a_constraint_declared_over_an_existing_vector_refuses_its_duplicate() {
    for mode in MODES {
        let dir = TempDir::new();
        let path = dir.0.join("store.redb");
        let backend = open(&path, mode);
        with(&backend, &[json!({"_key": "a", "embedding": [1, 2]})]).await;
        backend
            .ensure_index("items", &embedding_index(true))
            .await
            .unwrap();

        let duplicate = backend
            .create_document("items", json!({"_key": "b", "embedding": [1, 2]}))
            .await;
        assert!(is_violation(&duplicate), "{mode}: {duplicate:?}");
        assert_eq!(keys(&backend).await, ["a"], "{mode}");

        // Update and replace onto the held value are refused; freeing it
        // by update, then by delete, lets another row take it.
        with(&backend, &[json!({"_key": "c", "embedding": [3, 4]})]).await;
        let update = backend
            .update_document("items", "c", json!({"embedding": [1, 2]}))
            .await;
        assert!(is_violation(&update), "{mode}: update {update:?}");
        let replace = backend
            .replace_document("items", "c", json!({"embedding": [1, 2]}))
            .await;
        assert!(is_violation(&replace), "{mode}: replace {replace:?}");
        backend
            .update_document("items", "a", json!({"embedding": [5, 6]}))
            .await
            .unwrap();
        backend
            .update_document("items", "c", json!({"embedding": [1, 2]}))
            .await
            .unwrap();
        backend.delete_document("items", "c").await.unwrap();
        backend
            .create_document("items", json!({"_key": "d", "embedding": [1, 2]}))
            .await
            .unwrap();
        assert_eq!(keys(&backend).await, ["a", "d"], "{mode}");
    }
}

/// A write that leaves the vector alone does not read it, unless an index is
/// over it: the entry of the document must stay as it was.
#[tokio::test]
async fn a_write_of_another_field_leaves_the_constraint_as_it_was() {
    for mode in MODES {
        for write in ["update", "write back", "batch update", "batch write back"] {
            let dir = TempDir::new();
            let backend = open(&dir.0.join("store.redb"), mode);
            with(&backend, &[json!({"_key": "a", "embedding": [1, 2]})]).await;
            let index = embedding_index(true);
            backend.ensure_index("items", &index).await.unwrap();

            let mut read = backend.get_document("items", "a").await.unwrap().unwrap();
            read["n"] = json!(1);
            let (collection, key) = ("items".to_string(), "a".to_string());
            match write {
                "update" => {
                    let patch = json!({"n": 1});
                    backend.update_document("items", "a", patch).await.unwrap();
                }
                "write back" => {
                    backend.replace_document("items", "a", read).await.unwrap();
                }
                _ => {
                    let change = if write == "batch update" {
                        let merge = json!({"n": 1});
                        BatchOp::Update {
                            collection,
                            key,
                            merge,
                        }
                    } else {
                        BatchOp::Replace {
                            collection,
                            key,
                            doc: read,
                        }
                    };
                    backend.execute_batch(vec![change]).await.unwrap();
                }
            }
            let after = backend.get_document("items", "a").await.unwrap().unwrap();
            assert_eq!(after["n"], 1, "{mode}: {write}");
            assert_eq!(after["_vector"]["dimension"], 2, "{mode}: {write}");

            let twin = json!({"_key": "b", "embedding": [1, 2]});
            let refused = backend.create_document("items", twin.clone()).await;
            assert!(is_violation(&refused), "{mode}: {write}: {refused:?}");
            backend.delete_document("items", "a").await.unwrap();
            backend.create_document("items", twin).await.unwrap();
            assert_eq!(keys(&backend).await, ["b"], "{mode}: {write}");
        }
    }
}

#[tokio::test]
async fn a_constraint_over_existing_duplicate_vectors_is_refused_and_changes_nothing() {
    for mode in MODES {
        let dir = TempDir::new();
        let path = dir.0.join("store.redb");
        let backend = open(&path, mode);
        with(
            &backend,
            &[
                json!({"_key": "a", "embedding": [1, 2]}),
                json!({"_key": "b", "embedding": [1, 2]}),
            ],
        )
        .await;
        let declared = backend.ensure_index("items", &embedding_index(true)).await;
        assert!(is_violation(&declared), "{mode}: {declared:?}");
        assert!(
            backend.list_indexes("items").await.unwrap().is_empty(),
            "{mode}"
        );
        assert_eq!(keys(&backend).await, ["a", "b"], "{mode}");
    }
}

#[tokio::test]
async fn the_constraint_holds_after_reopen_in_every_persistent_mode() {
    for mode in &MODES[1..] {
        for reopened in &MODES[1..] {
            let dir = TempDir::new();
            let path = dir.0.join("store.redb");
            {
                let backend = open(&path, mode);
                with(&backend, &[json!({"_key": "a", "embedding": [1, 2]})]).await;
                backend
                    .ensure_index("items", &embedding_index(true))
                    .await
                    .unwrap();
            }
            let backend = open(&path, reopened);
            let duplicate = backend
                .create_document("items", json!({"_key": "b", "embedding": [1, 2]}))
                .await;
            assert!(
                is_violation(&duplicate),
                "{mode} reopened {reopened}: {duplicate:?}"
            );
            assert_eq!(keys(&backend).await, ["a"], "{mode} reopened {reopened}");
        }
    }
}

#[tokio::test]
async fn a_snapshot_declaring_the_constraint_over_an_existing_vector_is_refused() {
    for mode in MODES {
        let dir = TempDir::new();
        let path = dir.0.join("store.redb");
        let backend = open(&path, mode);
        with(&backend, &[json!({"_key": "a", "embedding": [1, 2]})]).await;
        let imported = backend
            .import_snapshot(&json!({"collections": {"items": {
                "type": "document",
                "indexes": [embedding_index(true)],
                "documents": {"b": {"_key": "b", "embedding": [1, 2]}}
            }}}))
            .await;
        assert!(is_violation(&imported), "{mode}: {imported:?}");
        assert!(
            backend.list_indexes("items").await.unwrap().is_empty(),
            "{mode}"
        );
        assert_eq!(keys(&backend).await, ["a"], "{mode}");
    }
}

#[tokio::test]
async fn an_index_over_the_read_marker_is_refused_in_every_mode() {
    for mode in MODES {
        let dir = TempDir::new();
        let path = dir.0.join("store.redb");
        let backend = open(&path, mode);
        with(&backend, &[json!({"_key": "a", "embedding": [1, 2]})]).await;
        for (unique, field) in [(true, "_vector"), (false, "_vector.dimension")] {
            let def = IndexDef {
                index_type: IndexType::Persistent,
                fields: vec![field.into()],
                unique,
                sparse: false,
                name: None,
            };
            let declared = backend.ensure_index("items", &def).await;
            assert!(
                matches!(declared, Err(CogniGraphError::ValidationError(_))),
                "{mode} {field}: {declared:?}"
            );
        }
        assert!(
            backend.list_indexes("items").await.unwrap().is_empty(),
            "{mode}"
        );
    }
}
