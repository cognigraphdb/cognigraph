//! An index declared without a name is stored under a generated one, its
//! fields joined by `_` with `_idx` or `_unique`. That name must be one a
//! declaration and an import accept: a field containing `/` or NUL would make
//! one they refuse, so such a declaration is refused whole, before the
//! catalog or any entry changes, and an index that names itself is accepted
//! and round-trips through a snapshot. A definition an earlier release stored
//! under such a name can be replaced before removing it, and an
//! import that meets one says which index to rename.

use cognigraph_core::{CogniGraphError, CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use redb::{Database, TableDefinition};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const INDEXES: TableDefinition<'_, &str, &str> = TableDefinition::new("indexes");
const MODES: [&str; 4] = [
    "in-memory",
    "resident-embedded",
    "resident-sidecar",
    "paged-sidecar",
];
const FIELDS: [&str; 2] = ["a/b", "a\u{0}b"];

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-index-generated-names-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn store(&self) -> PathBuf {
        self.0.join("data.redb")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path, mode: &str) -> NativeBackend {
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

fn def(field: &str, unique: bool, name: Option<&str>) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec![field.into()],
        unique,
        sparse: false,
        name: name.map(str::to_string),
    }
}

async fn collection_names(backend: &NativeBackend) -> Vec<String> {
    let mut names: Vec<String> = backend
        .list_collections()
        .await
        .unwrap()
        .into_iter()
        .map(|info| info.name)
        .collect();
    names.sort();
    names
}

async fn index_names(backend: &NativeBackend, collection: &str) -> Vec<String> {
    let mut names: Vec<String> = backend
        .list_indexes(collection)
        .await
        .unwrap()
        .into_iter()
        .map(|def| def.name.unwrap())
        .collect();
    names.sort();
    names
}

fn validation_message<T: std::fmt::Debug>(result: cognigraph_core::Result<T>) -> String {
    match result {
        Err(CogniGraphError::ValidationError(message)) => message,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_declaration_whose_generated_name_would_not_import_is_refused_whole() {
    for mode in MODES {
        for field in FIELDS {
            for unique in [false, true] {
                for existing in [true, false] {
                    let case = format!("{mode} {field:?} unique={unique} existing={existing}");
                    let dir = TempDir::new();
                    let backend = open(&dir.store(), mode);
                    if existing {
                        backend
                            .ensure_collection("c", CollectionType::Document)
                            .await
                            .unwrap();
                        backend
                            .create_document("c", json!({"_key": "k", "x": 1}))
                            .await
                            .unwrap();
                    }
                    let message = validation_message(
                        backend.ensure_index("c", &def(field, unique, None)).await,
                    );
                    assert!(
                        message.contains("generated index name") && message.contains("name"),
                        "{case}: {message}"
                    );
                    if existing {
                        assert_eq!(collection_names(&backend).await, ["c"], "{case}");
                        assert!(index_names(&backend, "c").await.is_empty(), "{case}");
                        assert_eq!(
                            backend.list_documents("c", None, None).await.unwrap().len(),
                            1,
                            "{case}"
                        );
                    } else {
                        assert!(collection_names(&backend).await.is_empty(), "{case}");
                        assert!(
                            matches!(
                                backend.list_documents("c", None, None).await,
                                Err(CogniGraphError::CollectionNotFound(_))
                            ),
                            "{case}: no collection was made"
                        );
                    }
                    if mode != "in-memory" {
                        drop(backend);
                        let reopened = open(&dir.store(), mode);
                        assert!(index_names(&reopened, "c").await.is_empty(), "{case}");
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn an_invalid_explicit_name_is_refused_before_collection_creation() {
    for mode in MODES {
        for name in ["a/b", "a\u{0}b", "", ".", ".."] {
            let dir = TempDir::new();
            let backend = open(&dir.store(), mode);
            let message = validation_message(
                backend
                    .ensure_index("c", &def("x", false, Some(name)))
                    .await,
            );
            assert!(
                message.contains("index names"),
                "{mode} {name:?}: {message}"
            );
            assert!(
                collection_names(&backend).await.is_empty(),
                "{mode} {name:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_named_index_on_such_a_field_round_trips_in_every_mode() {
    for source in MODES {
        for field in FIELDS {
            for unique in [false, true] {
                let case = format!("{source} {field:?} unique={unique}");
                let dir = TempDir::new();
                let backend = open(&dir.store(), source);
                backend
                    .create_document("c", json!({"_key": "k", "x": 1}))
                    .await
                    .unwrap();
                backend
                    .ensure_index("c", &def(field, unique, Some("ab_index")))
                    .await
                    .unwrap_or_else(|e| panic!("{case}: {e}"));
                // The other unnamed definitions keep their generated names.
                backend
                    .ensure_index("c", &def("x", unique, None))
                    .await
                    .unwrap_or_else(|e| panic!("{case}: {e}"));
                let snapshot = backend.export_json().await.unwrap();
                for target in MODES {
                    let target_dir = TempDir::new();
                    let restored = open(&target_dir.store(), target);
                    restored
                        .import_json(&snapshot)
                        .await
                        .unwrap_or_else(|e| panic!("{case} -> {target}: {e}"));
                    let generated = if unique { "x_unique" } else { "x_idx" };
                    assert_eq!(
                        index_names(&restored, "c").await,
                        ["ab_index", generated],
                        "{case} -> {target}"
                    );
                    let again = restored.export_json().await.unwrap();
                    assert_eq!(
                        again["collections"]["c"]["indexes"],
                        snapshot["collections"]["c"]["indexes"],
                        "{case} -> {target}: the definitions export as they were"
                    );
                }
            }
        }
    }
}

/// A persistent store holding a legacy name no longer accepted at creation.
async fn affected_store(dir: &TempDir, mode: &str, name: &str) -> NativeBackend {
    let path = dir.store();
    {
        let backend = open(&path, mode);
        backend
            .ensure_collection("c", CollectionType::Document)
            .await
            .unwrap();
    }
    {
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(INDEXES).unwrap();
            let stored = def("a/b", true, Some(name));
            table
                .insert(
                    format!("c\0{name}").as_str(),
                    serde_json::to_string(&stored).unwrap().as_str(),
                )
                .unwrap();
        }
        txn.commit().unwrap();
    }
    // Populate the legacy constraint through Native so its holder survives reopen.
    {
        let backend = open(&path, mode);
        backend
            .create_document("c", json!({"_key":"k","a/b":1}))
            .await
            .unwrap();
    }
    open(&path, mode)
}

async fn assert_holder(backend: &NativeBackend, allowed: &[&str]) {
    let result = backend
        .create_document("c", json!({"_key":"other","a/b":1}))
        .await;
    match result {
        Err(CogniGraphError::UniqueViolation {
            collection,
            index,
            existing,
        }) => {
            assert_eq!(collection, "c");
            assert!(
                allowed.contains(&index.as_str()),
                "unexpected index {index}"
            );
            assert_eq!(existing, "k");
        }
        other => panic!("expected unique violation on {allowed:?}, got {other:?}"),
    }
}

#[tokio::test]
async fn an_affected_store_or_export_has_a_recovery_path() {
    for mode in ["resident-embedded", "resident-sidecar", "paged-sidecar"] {
        // The export says which index to rename, and imports once renamed.
        let dir = TempDir::new();
        let backend = affected_store(&dir, mode, "a/b_idx").await;
        assert_eq!(index_names(&backend, "c").await, ["a/b_idx"], "{mode}");
        assert_holder(&backend, &["a/b_idx"]).await;
        let mut snapshot = backend.export_json().await.unwrap();
        let fresh = NativeBackend::new();
        let message = validation_message(fresh.import_json(&snapshot).await);
        assert!(
            message.contains("a/b_idx") && message.contains("`c`"),
            "{mode}: {message}"
        );
        assert!(
            collection_names(&fresh).await.is_empty(),
            "{mode}: nothing imported"
        );
        snapshot["collections"]["c"]["indexes"][0]["name"] = Value::from("a_b_idx");
        fresh
            .import_json(&snapshot)
            .await
            .unwrap_or_else(|e| panic!("{mode}: renamed: {e}"));
        assert_eq!(index_names(&fresh, "c").await, ["a_b_idx"], "{mode}");
        backend
            .ensure_index("c", &def("a/b", true, Some("a_b_idx")))
            .await
            .unwrap();
        assert_eq!(index_names(&backend, "c").await.len(), 2);
        assert_holder(&backend, &["a/b_idx", "a_b_idx"]).await;
        assert!(backend.drop_index("c", "a/b_idx").await.unwrap(), "{mode}");
        assert_holder(&backend, &["a_b_idx"]).await;
        drop(backend);
        let backend = open(&dir.store(), mode);
        assert_holder(&backend, &["a_b_idx"]).await;
        let snapshot = backend.export_json().await.unwrap();
        NativeBackend::new()
            .import_json(&snapshot)
            .await
            .unwrap_or_else(|e| panic!("{mode}: redeclared: {e}"));
    }
}

#[tokio::test]
async fn dot_index_names_can_be_removed_from_legacy_stores_and_renamed_in_exports() {
    for mode in ["resident-embedded", "resident-sidecar", "paged-sidecar"] {
        for name in [".", ".."] {
            let dir = TempDir::new();
            let backend = affected_store(&dir, mode, name).await;
            assert_eq!(index_names(&backend, "c").await, [name]);
            let mut snapshot = backend.export_json().await.unwrap();
            let fresh = NativeBackend::new();
            let message = validation_message(fresh.import_json(&snapshot).await);
            assert!(
                message.contains(&format!("`{name}`")) && message.contains("rename"),
                "{message}"
            );
            assert!(collection_names(&fresh).await.is_empty());
            snapshot["collections"]["c"]["indexes"][0]["name"] = Value::from("email.v1");
            fresh.import_json(&snapshot).await.unwrap();
            assert_eq!(index_names(&fresh, "c").await, ["email.v1"]);
            assert!(backend.drop_index("c", name).await.unwrap());
            drop(backend);
            assert!(index_names(&open(&dir.store(), mode), "c").await.is_empty());
        }
    }
}
