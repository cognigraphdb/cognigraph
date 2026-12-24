//! A snapshot document's identity comes from where the snapshot puts it: its
//! collection and its key in that collection's `documents` map. A document
//! that leaves out `_key` or `_id` is given them; one that states either
//! differently, or is not an object, is refused before anything is written,
//! so a refused import leaves the store as it was. Holds in every storage
//! mode and across reopen.

use cognigraph_core::{CogniGraphError, GraphBackend, VectorSearchOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-snapshot-identity-{}",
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

/// Two documents and an edge that leave out their identity, in part or whole.
fn snapshot_without_identity() -> Value {
    json!({"collections": {
        "docs": {"type": "document", "documents": {
            "a": {"content": "needle one", "embedding": [1.0, 0.0]},
            "b": {"_key": "b", "content": "needle two", "embedding": [0.9, 0.1]},
        }},
        "links": {"type": "edge", "documents": {
            "l": {"_from": "docs/a", "_to": "docs/b"},
        }},
    }})
}

async fn assert_identity(backend: &NativeBackend, context: &str) {
    for (collection, key) in [("docs", "a"), ("docs", "b"), ("links", "l")] {
        let doc = backend
            .get_document(collection, key)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("{context}: {collection}/{key} missing"));
        assert_eq!(doc["_key"], json!(key), "{context}: {collection}/{key}");
        assert_eq!(
            doc["_id"],
            json!(format!("{collection}/{key}")),
            "{context}: {collection}/{key}"
        );
    }
    let text: Vec<Value> = backend
        .text_search("docs", "needle", &["content".to_string()], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|hit| hit.document["_id"].clone())
        .collect();
    assert_eq!(text, [json!("docs/a"), json!("docs/b")], "{context}: text");
    let opts = VectorSearchOpts {
        threshold: None,
        limit: 10,
        model_name: None,
        filter: Vec::new(),
    };
    let vector: Vec<Value> = backend
        .vector_search("docs", &[1.0, 0.0], &opts)
        .await
        .unwrap()
        .into_iter()
        .map(|hit| hit.document["_id"].clone())
        .collect();
    assert_eq!(
        vector,
        [json!("docs/a"), json!("docs/b")],
        "{context}: vector"
    );
}

#[tokio::test]
async fn a_document_without_identity_gets_it_from_its_collection_and_key() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        backend
            .import_snapshot(&snapshot_without_identity())
            .await
            .unwrap();
        assert_identity(&backend, mode).await;
        if mode != "memory" {
            drop(backend);
            assert_identity(&open(&dir, mode), &format!("{mode}, reopened")).await;
        }
    }
}

#[tokio::test]
async fn a_document_that_states_another_identity_refuses_the_whole_import() {
    let cases: [(&str, Value, &str); 5] = [
        ("_id of another key", json!({"_id": "bad/y"}), "`_id`"),
        (
            "_id in another collection",
            json!({"_id": "other/x"}),
            "`_id`",
        ),
        ("_id not a string", json!({"_id": 7}), "`_id`"),
        ("_key of another key", json!({"_key": "y"}), "`_key`"),
        ("not an object", json!(["x"]), "object"),
    ];
    for mode in MODES {
        for (case, document, named) in &cases {
            let dir = TempDir::new();
            let backend = open(&dir, mode);
            // The good collection comes first in the snapshot, so a refusal
            // that came after writing would leave it behind.
            let snapshot = json!({"collections": {
                "aaa": {"type": "document", "documents": {"ok": {"content": "fine"}}},
                "bad": {"type": "document", "documents": {"x": document}},
            }});
            let error = backend
                .import_snapshot(&snapshot)
                .await
                .expect_err(&format!("{mode}: {case} must be refused"));
            let CogniGraphError::ValidationError(message) = &error else {
                panic!("{mode}: {case}: {error}");
            };
            assert!(
                message.contains("bad") && message.contains("`x`") && message.contains(named),
                "{mode}: {case}: {message}"
            );
            let names: Vec<String> = backend
                .list_collections()
                .await
                .unwrap()
                .into_iter()
                .map(|info| info.name)
                .collect();
            assert!(names.is_empty(), "{mode}: {case}: {names:?} written");
        }
    }
}
