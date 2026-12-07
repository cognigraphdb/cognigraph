//! A collection created by an atomic batch is a Document collection in every
//! storage mode, at once and after reopening: an edge write into it is
//! refused, `ensure_collection(Edge)` leaves its type alone, and verbatim
//! bulk inserts find it.

use cognigraph_core::{BatchOp, CogniGraphError, CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-batch-type-{}",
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
    "memory",
    "resident-embedded",
    "resident-sidecar",
    "paged-sidecar",
];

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

async fn collection_type(backend: &NativeBackend, name: &str) -> String {
    backend
        .list_collections()
        .await
        .unwrap()
        .into_iter()
        .find(|info| info.name == name)
        .map(|info| info.collection_type)
        .unwrap_or_else(|| panic!("{name} is not listed"))
}

/// The checks the ticket names, against a backend where `notes` was made by
/// a batch. `round` keeps the bulk-inserted keys apart across reopen.
async fn behaves_as_a_document_collection(backend: &NativeBackend, mode: &str, round: &str) {
    let refused = backend
        .create_edge(
            "notes",
            json!({"_from": "notes/first", "_to": "notes/first"}),
        )
        .await;
    assert!(
        matches!(refused, Err(CogniGraphError::ValidationError(_))),
        "{mode} {round}: an edge into a document collection must be refused, got {refused:?}"
    );

    backend
        .ensure_collection("notes", CollectionType::Edge)
        .await
        .unwrap();
    assert_eq!(
        collection_type(backend, "notes").await,
        "document",
        "{mode} {round}: ensure_collection(Edge) changed the type"
    );
    backend
        .create_document("notes", json!({"_key": format!("doc-{round}")}))
        .await
        .unwrap_or_else(|error| panic!("{mode} {round}: document write refused: {error}"));

    backend
        .bulk_insert("notes", vec![json!({"_key": format!("bulk-{round}")})])
        .unwrap_or_else(|error| panic!("{mode} {round}: bulk insert refused: {error}"));
    assert!(
        backend
            .get_document("notes", &format!("bulk-{round}"))
            .await
            .unwrap()
            .is_some(),
        "{mode} {round}"
    );
}

#[tokio::test]
async fn a_batch_created_collection_is_a_document_collection_now_and_after_reopen() {
    for mode in MODES {
        let dir = TempDir::new();
        {
            let backend = open(&dir, mode);
            backend
                .execute_batch(vec![BatchOp::Insert {
                    collection: "notes".into(),
                    doc: json!({"_key": "first", "text": "hello"}),
                }])
                .await
                .unwrap();
            behaves_as_a_document_collection(&backend, mode, "fresh").await;
        }
        if mode != "memory" {
            let backend = open(&dir, mode);
            behaves_as_a_document_collection(&backend, mode, "reopened").await;
        }
    }
}

#[tokio::test]
async fn an_upsert_batch_records_the_type_too() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        backend
            .execute_batch(vec![BatchOp::Upsert {
                collection: "notes".into(),
                doc: json!({"_key": "first"}),
            }])
            .await
            .unwrap();
        behaves_as_a_document_collection(&backend, mode, "upsert").await;
    }
}
