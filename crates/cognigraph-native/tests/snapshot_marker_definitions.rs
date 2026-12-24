//! A store written before v2.9.45 can hold an index definition over the
//! `_vector` read marker, which holds nothing and answers nothing. Its
//! backup restores: an export leaves such a definition out, an import (an
//! export taken by an earlier release included) skips it, and every row,
//! embedding and valid definition comes back and works in every mode. A new
//! declaration over the marker is still refused.

use cognigraph_core::{
    CogniGraphError, CollectionType, GraphBackend, IndexDef, IndexType, VectorSearchOpts,
};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use redb::{Database, TableDefinition};
use serde_json::{Value, json};
use std::collections::HashMap;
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
            "cognigraph-snapshot-marker-{}",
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

fn index(name: &str, field: &str, unique: bool, sparse: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec![field.into()],
        unique,
        sparse,
        name: Some(name.into()),
    }
}

/// The marker definitions an earlier version accepted: non-unique, and
/// unique and sparse.
fn marker_definitions() -> [IndexDef; 2] {
    [
        index("dims", "_vector.dimension", false, false),
        index("dims_unique", "_vector.dimension", true, true),
    ]
}

/// A store in `mode` with two rows, a unique index over `email`, a
/// non-unique one over `x`, and both marker definitions written straight
/// into the definition table, as a store written before v2.9.45 holds them.
async fn legacy_store(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.store();
    {
        let backend = open(&path, mode);
        backend
            .ensure_collection("docs", CollectionType::Document)
            .await
            .unwrap();
        backend
            .ensure_index("docs", &index("email_index", "email", true, false))
            .await
            .unwrap();
        backend
            .ensure_index("docs", &index("x_idx", "x", false, false))
            .await
            .unwrap();
        for (key, x, email, embedding) in [
            ("a", 1, "a@example.test", [1.0, 0.0]),
            ("b", 2, "b@example.test", [0.0, 1.0]),
        ] {
            backend
                .create_document(
                    "docs",
                    json!({"_key": key, "x": x, "email": email, "embedding": embedding}),
                )
                .await
                .unwrap();
        }
    }
    {
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(INDEXES).unwrap();
            for def in marker_definitions() {
                table
                    .insert(
                        format!("docs\u{0}{}", def.name.as_deref().unwrap()).as_str(),
                        serde_json::to_string(&def).unwrap().as_str(),
                    )
                    .unwrap();
            }
        }
        txn.commit().unwrap();
    }
    open(&path, mode)
}

fn index_names(snapshot: &Value) -> Vec<String> {
    let mut names: Vec<String> = snapshot["collections"]["docs"]["indexes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|def| def["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

async fn query(backend: &NativeBackend, text: &str) -> Vec<Value> {
    backend.query(text, HashMap::new()).await.unwrap()
}

/// Rows, embeddings, both valid definitions and their enforcement, and no
/// marker definition, in a restored store.
async fn assert_restored(backend: &NativeBackend, case: &str) {
    let mut listed: Vec<String> = backend
        .list_indexes("docs")
        .await
        .unwrap()
        .into_iter()
        .map(|def| def.name.unwrap())
        .collect();
    listed.sort();
    assert_eq!(listed, ["email_index", "x_idx"], "{case}: definitions");
    assert_eq!(
        query(backend, "FOR d IN docs SORT d._key RETURN d._key").await,
        [json!("a"), json!("b")],
        "{case}: rows"
    );
    assert_eq!(
        query(backend, "FOR d IN docs FILTER d.x == 1 RETURN d._key").await,
        [json!("a")],
        "{case}: indexed filter"
    );
    assert_eq!(
        query(
            backend,
            "FOR d IN docs FILTER d._vector.dimension == 2 SORT d._key RETURN d._key"
        )
        .await,
        [json!("a"), json!("b")],
        "{case}: marker filter"
    );
    let hits = backend
        .vector_search(
            "docs",
            &[0.0, 1.0],
            &VectorSearchOpts {
                threshold: None,
                limit: 1,
                model_name: None,
                filter: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "{case}: embeddings");
    assert_eq!(hits[0].document["_key"], "b", "{case}: embeddings");
    let duplicate = backend
        .create_document("docs", json!({"_key": "c", "email": "a@example.test"}))
        .await;
    assert!(
        matches!(duplicate, Err(CogniGraphError::UniqueViolation { .. })),
        "{case}: the unique index holds: {duplicate:?}"
    );
}

#[tokio::test]
async fn an_export_leaves_marker_definitions_out() {
    for mode in PERSISTENT {
        let dir = TempDir::new();
        let backend = legacy_store(&dir, mode).await;
        let listed = backend.list_indexes("docs").await.unwrap();
        assert_eq!(listed.len(), 4, "{mode}: the store still lists them");
        let snapshot = backend.export_json().await.unwrap();
        assert_eq!(
            index_names(&snapshot),
            ["email_index", "x_idx"],
            "{mode}: export_json"
        );
        let mut text = Vec::new();
        for chunk in backend.export_chunks(None).unwrap() {
            text.extend_from_slice(&chunk.unwrap());
        }
        let streamed: Value = serde_json::from_slice(&text).unwrap();
        assert_eq!(
            index_names(&streamed),
            ["email_index", "x_idx"],
            "{mode}: export_chunks"
        );
    }
}

#[tokio::test]
async fn a_legacy_backup_restores_in_every_mode() {
    for source in PERSISTENT {
        let dir = TempDir::new();
        let snapshot = legacy_store(&dir, source)
            .await
            .export_json()
            .await
            .unwrap();
        for target in TARGETS {
            let case = format!("{source} -> {target}");
            let target_dir = TempDir::new();
            let restored = open(&target_dir.store(), target);
            restored
                .import_json(&snapshot)
                .await
                .unwrap_or_else(|e| panic!("{case}: import: {e}"));
            assert_restored(&restored, &case).await;
            assert_eq!(
                index_names(&restored.export_json().await.unwrap()),
                ["email_index", "x_idx"],
                "{case}: export of the restored store"
            );
            if target != "in-memory" {
                drop(restored);
                let reopened = open(&target_dir.store(), target);
                assert_restored(&reopened, &format!("{case} reopened")).await;
            }
        }
    }
}

#[tokio::test]
async fn an_export_that_still_carries_marker_definitions_imports() {
    // An export taken by v2.9.45 to v2.9.95 copied the definitions verbatim.
    let dir = TempDir::new();
    let mut snapshot = legacy_store(&dir, "resident-embedded")
        .await
        .export_json()
        .await
        .unwrap();
    for def in marker_definitions() {
        snapshot["collections"]["docs"]["indexes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(def).unwrap());
    }
    for target in TARGETS {
        let target_dir = TempDir::new();
        let restored = open(&target_dir.store(), target);
        restored
            .import_json(&snapshot)
            .await
            .unwrap_or_else(|e| panic!("{target}: import: {e}"));
        assert_restored(&restored, target).await;
        if target != "in-memory" {
            drop(restored);
            let reopened = open(&target_dir.store(), target);
            assert_restored(&reopened, &format!("{target} reopened")).await;
        }
    }
}

#[tokio::test]
async fn a_new_declaration_over_the_marker_is_still_refused() {
    for target in TARGETS {
        let dir = TempDir::new();
        let backend = open(&dir.store(), target);
        for def in marker_definitions() {
            let declared = backend.ensure_index("docs", &def).await;
            assert!(
                matches!(declared, Err(CogniGraphError::ValidationError(_))),
                "{target}: {declared:?}"
            );
        }
    }
}
