//! A snapshot import is all or nothing: every collection, index definition
//! and document is checked before anything is written, and then the whole
//! snapshot is stored in one commit. A refused import leaves the target as
//! it was, in memory and after a reopen.

use cognigraph_core::{GraphBackend, IndexDef, IndexType};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-import-atomic-{}",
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
        _ => NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
            .unwrap(),
    }
}

fn email_index() -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["email".into()],
        unique: true,
        sparse: false,
        name: None,
    }
}

/// What a reader can see of the target: collections with their types and
/// counts, and every document of the named collections.
async fn visible(backend: &NativeBackend, names: &[&str]) -> Value {
    let mut collections: Vec<Value> = backend
        .list_collections()
        .await
        .unwrap()
        .into_iter()
        .map(|c| json!([c.name, c.collection_type, c.count]))
        .collect();
    collections.sort_by_key(|c| c.to_string());
    let mut docs = Vec::new();
    for name in names {
        for key in ["n1", "n2", "u1", "u2", "u3", "x"] {
            if let Some(doc) = backend.get_document(name, key).await.unwrap() {
                docs.push(doc);
            }
        }
    }
    json!({"collections": collections, "docs": docs})
}

async fn seed(backend: &NativeBackend) {
    backend.ensure_index("users", &email_index()).await.unwrap();
    backend
        .create_document(
            "users",
            json!({"_key": "u1", "email": "taken@example.org", "handle": "first"}),
        )
        .await
        .unwrap();
    backend
        .create_edge(
            "links",
            json!({"_key": "x", "_from": "users/u1", "_to": "users/u1"}),
        )
        .await
        .unwrap();
}

async fn refused_without_a_trace(snapshot: Value, expected: &str) {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        seed(&backend).await;
        let names = ["notes", "users", "links"];
        let before = visible(&backend, &names).await;

        let error = backend.import_snapshot(&snapshot).await.unwrap_err();
        assert!(error.to_string().contains(expected), "{mode}: {error}");

        assert_eq!(visible(&backend, &names).await, before, "{mode}");
        if mode != "memory" {
            drop(backend);
            assert_eq!(
                visible(&open(&dir, mode), &names).await,
                before,
                "{mode}: reopened"
            );
        }
    }
}

#[tokio::test]
async fn an_import_whose_last_row_breaks_a_unique_index_stores_nothing() {
    refused_without_a_trace(
        json!({"collections": {
            "notes": {"type": "document", "documents": {
                "n1": {"text": "first"}, "n2": {"text": "second"}
            }},
            "users": {"type": "document", "documents": {
                "u2": {"email": "new@example.org"},
                "u3": {"email": "taken@example.org"}
            }}
        }}),
        "unique",
    )
    .await;
}

#[tokio::test]
async fn two_rows_of_one_import_cannot_share_a_unique_value() {
    refused_without_a_trace(
        json!({"collections": {
            "users": {"type": "document", "documents": {
                "u2": {"email": "same@example.org"},
                "u3": {"email": "same@example.org"}
            }}
        }}),
        "unique",
    )
    .await;
}

#[tokio::test]
async fn an_import_naming_an_existing_collection_with_another_type_stores_nothing() {
    refused_without_a_trace(
        json!({"collections": {
            "notes": {"type": "document", "documents": {"n1": {"text": "first"}}},
            "users": {"type": "edge", "documents": {}}
        }}),
        "users",
    )
    .await;
}

#[tokio::test]
async fn an_edge_without_endpoints_stores_nothing() {
    refused_without_a_trace(
        json!({"collections": {
            "notes": {"type": "document", "documents": {"n1": {"text": "first"}}},
            "links": {"type": "edge", "documents": {"y": {"_from": "users/u1"}}}
        }}),
        "_to",
    )
    .await;
}

#[tokio::test]
async fn a_document_that_is_not_an_object_stores_nothing() {
    refused_without_a_trace(
        json!({"collections": {
            "notes": {"type": "document", "documents": {"n1": {"text": "first"}, "n2": 7}}
        }}),
        "JSON object",
    )
    .await;
}

#[tokio::test]
async fn a_conflicting_index_definition_stores_nothing() {
    let mut other = email_index();
    other.unique = false;
    other.name = Some("email_unique".into());
    refused_without_a_trace(
        json!({"collections": {
            "notes": {"type": "document", "documents": {"n1": {"text": "first"}}},
            "users": {"type": "document", "indexes": [other], "documents": {}}
        }}),
        "different definition",
    )
    .await;
}

#[tokio::test]
async fn an_accepted_import_frees_and_takes_unique_values_in_one_go() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        seed(&backend).await;
        // u1 gives its address up and u2 takes it, in the same snapshot.
        backend
            .import_snapshot(&json!({"collections": {
                "users": {"type": "document", "documents": {
                    "u1": {"email": "moved@example.org"},
                    "u2": {"email": "taken@example.org"}
                }},
                "fresh": {"type": "document",
                    "indexes": [{"index_type": "persistent", "fields": ["code"], "unique": true}],
                    "documents": {"f1": {"code": 1}}}
            }}))
            .await
            .unwrap();
        let u2 = backend.get_document("users", "u2").await.unwrap().unwrap();
        assert_eq!(u2["email"], json!("taken@example.org"), "{mode}");
        let duplicate = backend
            .create_document("fresh", json!({"_key": "f2", "code": 1}))
            .await
            .unwrap_err();
        assert!(
            duplicate.to_string().contains("unique"),
            "{mode}: {duplicate}"
        );
    }
}

#[tokio::test]
async fn an_upsert_after_an_import_finds_the_imported_edge() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        // Builds the edge triple index of `links` before the import.
        backend
            .upsert_edge("links", "v/0", "v/0", "r", json!({}))
            .await
            .unwrap();
        backend
            .import_snapshot(&json!({"collections": {
                "links": {"type": "edge", "documents": {
                    "imp": {"_from": "v/1", "_to": "v/2", "relation_type": "r"}
                }}
            }}))
            .await
            .unwrap();
        let upserted = backend
            .upsert_edge("links", "v/1", "v/2", "r", json!({"weight": 2}))
            .await
            .unwrap();
        assert_eq!(upserted["_key"], json!("imp"), "{mode}");
        let count = backend
            .list_collections()
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.name == "links")
            .unwrap()
            .count;
        assert_eq!(count, 2, "{mode}");
    }
}

fn handle_index() -> Value {
    json!({"index_type": "persistent", "fields": ["handle"], "unique": true})
}

#[tokio::test]
async fn a_new_unique_index_is_checked_against_the_rows_already_stored() {
    // u1 holds the handle before the snapshot declares it unique.
    refused_without_a_trace(
        json!({"collections": {
            "users": {"type": "document", "indexes": [handle_index()], "documents": {
                "u2": {"email": "new@example.org", "handle": "first"}
            }}
        }}),
        "unique",
    )
    .await;
}

#[tokio::test]
async fn a_new_unique_index_keeps_the_values_of_stored_rows_after_a_reopen() {
    for mode in MODES {
        let dir = TempDir::new();
        let mut backend = open(&dir, mode);
        seed(&backend).await;
        backend
            .import_snapshot(&json!({"collections": {
                "users": {"type": "document", "indexes": [handle_index()], "documents": {
                    "u2": {"email": "new@example.org", "handle": "second"}
                }}
            }}))
            .await
            .unwrap();
        if mode != "memory" {
            drop(backend);
            backend = open(&dir, mode);
        }
        let duplicate = backend
            .create_document("users", json!({"_key": "u3", "handle": "first"}))
            .await
            .unwrap_err();
        assert!(
            duplicate.to_string().contains("unique"),
            "{mode}: {duplicate}"
        );
    }
}
