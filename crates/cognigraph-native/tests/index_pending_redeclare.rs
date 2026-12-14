//! A store written before an index declaration created its collection can
//! hold a declaration whose collection does not exist. Opening it leaves
//! that alone, and such a declaration answers no read. Declaring the same
//! index again (with or without its name) creates the collection, as a first
//! declaration does: the catalog, the listing, both filter paths, the export,
//! a reopen and an import then all show the collection. A different
//! definition under the same name is still refused and creates nothing.

use cognigraph_core::{
    CogniGraphError, CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use redb::{Database, TableDefinition};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const INDEXES: TableDefinition<'_, &str, &str> = TableDefinition::new("indexes");
const PERSISTENT: [&str; 3] = ["resident-embedded", "resident-sidecar", "paged-sidecar"];
const TARGETS: [&str; 4] = [
    "in-memory",
    "resident-embedded",
    "resident-sidecar",
    "paged-sidecar",
];

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-index-pending-redeclare-{}",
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

fn declaration(name: Option<&str>) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["x".into()],
        unique: false,
        sparse: false,
        name: name.map(str::to_string),
    }
}

/// A store in `mode` holding `x_idx` on `ghost` without a collection entry.
fn pending_store(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.store();
    drop(open(&path, mode));
    {
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(INDEXES).unwrap();
            table
                .insert(
                    "ghost\u{0}x_idx",
                    serde_json::to_string(&declaration(Some("x_idx")))
                        .unwrap()
                        .as_str(),
                )
                .unwrap();
        }
        txn.commit().unwrap();
    }
    open(&path, mode)
}

fn eq(field: &str, value: Value) -> Vec<FieldPredicate> {
    vec![FieldPredicate {
        path: vec![field.to_string()],
        op: PredicateOp::Eq,
        value,
    }]
}

async fn in_catalog(backend: &NativeBackend) -> bool {
    backend
        .list_collections()
        .await
        .unwrap()
        .iter()
        .any(|info| info.name == "ghost")
}

async fn exported(backend: &NativeBackend) -> Option<Value> {
    backend.export_json().await.unwrap()["collections"]
        .get("ghost")
        .cloned()
}

/// The collection is absent everywhere, and the declaration answers nothing.
async fn assert_absent(backend: &NativeBackend, case: &str) {
    assert!(!in_catalog(backend).await, "{case}: catalog");
    assert!(
        matches!(
            backend.list_documents("ghost", None, None).await,
            Err(CogniGraphError::CollectionNotFound(_))
        ),
        "{case}: listing"
    );
    for field in ["x", "y"] {
        assert!(
            matches!(
                backend
                    .list_documents_filtered("ghost", &eq(field, json!(1)), None, None, None)
                    .await,
                Err(CogniGraphError::CollectionNotFound(_))
            ),
            "{case}: filter on {field}"
        );
    }
    assert!(exported(backend).await.is_none(), "{case}: export");
    assert!(
        !backend
            .index_answers_equality("ghost", "x_idx")
            .await
            .unwrap(),
        "{case}: a declaration without its collection serves no read"
    );
}

/// The collection exists, empty, with its declaration, everywhere.
async fn assert_present(backend: &NativeBackend, case: &str) {
    assert!(in_catalog(backend).await, "{case}: catalog");
    assert!(
        backend
            .list_documents("ghost", None, None)
            .await
            .unwrap_or_else(|e| panic!("{case}: listing: {e}"))
            .is_empty(),
        "{case}: listing"
    );
    for field in ["x", "y"] {
        assert!(
            backend
                .list_documents_filtered("ghost", &eq(field, json!(1)), None, None, None)
                .await
                .unwrap_or_else(|e| panic!("{case}: filter on {field}: {e}"))
                .is_empty(),
            "{case}: filter on {field}"
        );
    }
    let entry = exported(backend)
        .await
        .unwrap_or_else(|| panic!("{case}: export"));
    assert_eq!(entry["type"], "document", "{case}: export type");
    assert_eq!(
        entry["indexes"][0]["name"], "x_idx",
        "{case}: export indexes"
    );
    assert!(
        backend
            .index_answers_equality("ghost", "x_idx")
            .await
            .unwrap(),
        "{case}: the declaration serves reads"
    );
    let listed = backend.list_indexes("ghost").await.unwrap();
    assert_eq!(listed.len(), 1, "{case}: one declaration");
}

#[tokio::test]
async fn redeclaring_a_pending_index_creates_its_collection() {
    for mode in PERSISTENT {
        for name in [None, Some("x_idx")] {
            let case = format!("{mode} name={name:?}");
            let dir = TempDir::new();
            let backend = pending_store(&dir, mode);
            assert_absent(&backend, &format!("{case} before")).await;
            backend
                .ensure_index("ghost", &declaration(name))
                .await
                .unwrap_or_else(|e| panic!("{case}: {e}"));
            assert_present(&backend, &format!("{case} after")).await;
            // Declaring it once more changes nothing.
            backend
                .ensure_index("ghost", &declaration(name))
                .await
                .unwrap();
            assert_present(&backend, &format!("{case} again")).await;
            let snapshot = backend.export_json().await.unwrap();
            drop(backend);
            let reopened = open(&dir.store(), mode);
            assert_present(&reopened, &format!("{case} reopened")).await;
            reopened
                .create_document("ghost", json!({"_key": "g", "x": 1}))
                .await
                .unwrap();
            let rows = reopened
                .list_documents_filtered("ghost", &eq("x", json!(1)), None, None, None)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1, "{case}: the declaration answers");
            for target in TARGETS {
                let target_dir = TempDir::new();
                let restored = open(&target_dir.store(), target);
                restored
                    .import_json(&snapshot)
                    .await
                    .unwrap_or_else(|e| panic!("{case} -> {target}: {e}"));
                assert_present(&restored, &format!("{case} -> {target}")).await;
            }
        }
    }
}

#[tokio::test]
async fn opening_leaves_a_pending_declaration_alone() {
    for mode in PERSISTENT {
        let dir = TempDir::new();
        let backend = pending_store(&dir, mode);
        assert_absent(&backend, mode).await;
        assert_eq!(
            backend.list_indexes("ghost").await.unwrap().len(),
            1,
            "{mode}"
        );
        drop(backend);
        let reopened = open(&dir.store(), mode);
        assert_absent(&reopened, &format!("{mode} reopened")).await;
    }
}

#[tokio::test]
async fn a_different_definition_under_the_pending_name_creates_nothing() {
    for mode in PERSISTENT {
        let dir = TempDir::new();
        let backend = pending_store(&dir, mode);
        let different = IndexDef {
            fields: vec!["y".into()],
            ..declaration(Some("x_idx"))
        };
        assert!(
            matches!(
                backend.ensure_index("ghost", &different).await,
                Err(CogniGraphError::ValidationError(_))
            ),
            "{mode}"
        );
        assert_absent(&backend, mode).await;
        // A unique definition is never pending; declaring one on an edge
        // collection is still refused.
        backend
            .ensure_collection("links", CollectionType::Edge)
            .await
            .unwrap();
        assert!(
            backend
                .ensure_index(
                    "links",
                    &IndexDef {
                        unique: true,
                        ..declaration(None)
                    }
                )
                .await
                .is_err(),
            "{mode}"
        );
    }
}
