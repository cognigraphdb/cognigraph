//! A CGQL statement that writes many rows makes them durable with one
//! commit at its end: each row is still its own transaction, applied and
//! visible when it returns, and a failure keeps the rows before it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-group-commit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn open(&self, paged: bool) -> NativeBackend {
        if paged {
            NativeBackend::open_with_modes(
                self.0.join("paged.redb"),
                VectorMode::Sidecar,
                StorageMode::Paged,
                1 << 20,
            )
            .unwrap()
        } else {
            NativeBackend::open(self.0.join("resident.redb")).unwrap()
        }
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn durable_commits(backend: &NativeBackend) -> u64 {
    backend
        .store
        .as_ref()
        .unwrap()
        .durable_commits
        .load(Ordering::SeqCst)
}

async fn write(
    backend: &NativeBackend,
    query: &str,
    binds: Value,
) -> Result<Vec<Value>, ExecutionError> {
    let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
    parse_and_execute_backend_with_options(
        query,
        backend,
        &binds,
        QueryMode::ReadWrite,
        ExecutionBudget::default(),
    )
    .await
}

fn keys(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("k{n:02}")).collect()
}

async fn stored(backend: &NativeBackend) -> Vec<String> {
    let mut found: Vec<String> = backend
        .list_documents("c", None, None)
        .await
        .unwrap()
        .iter()
        .filter_map(|doc| doc.get("_key").and_then(Value::as_str).map(str::to_string))
        .collect();
    found.sort();
    found
}

#[tokio::test]
async fn a_many_row_insert_is_made_durable_with_one_commit() {
    for paged in [false, true] {
        let dir = TempDir::new();
        let backend = dir.open(paged);
        backend
            .ensure_collection("c", CollectionType::Document)
            .await
            .unwrap();
        let before = durable_commits(&backend);
        let rows = write(
            &backend,
            "FOR k IN @keys INSERT {_key: k} INTO c RETURN NEW._key",
            json!({"keys": keys(50)}),
        )
        .await
        .unwrap();
        assert_eq!(rows.len(), 50, "paged {paged}");
        assert_eq!(durable_commits(&backend) - before, 1, "paged {paged}");
        drop(backend);
        // Reopened from disk: every row is there.
        assert_eq!(stored(&dir.open(paged)).await, keys(50), "paged {paged}");
    }
}

/// A crash leaves the file as it is on disk while the store is open; a
/// clean close would make every commit durable and hide a missing one.
#[tokio::test]
async fn a_finished_statement_is_on_disk_before_the_store_closes() {
    for paged in [false, true] {
        let dir = TempDir::new();
        let backend = dir.open(paged);
        backend
            .ensure_collection("c", CollectionType::Document)
            .await
            .unwrap();
        write(
            &backend,
            "FOR k IN @keys INSERT {_key: k} INTO c",
            json!({"keys": keys(20)}),
        )
        .await
        .unwrap();
        let file = if paged { "paged.redb" } else { "resident.redb" };
        let crashed = TempDir::new();
        std::fs::copy(dir.0.join(file), crashed.0.join(file)).unwrap();
        drop(backend);
        assert_eq!(
            stored(&crashed.open(paged)).await,
            keys(20),
            "paged {paged}"
        );
    }
}

#[tokio::test]
async fn an_upsert_reads_the_rows_written_before_it_in_the_same_statement() {
    let dir = TempDir::new();
    let backend = dir.open(false);
    backend
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    let before = durable_commits(&backend);
    write(
        &backend,
        "FOR name IN @names UPSERT {name: name} INSERT {name: name, n: 1} \
         UPDATE {n: 2} IN c",
        json!({"names": ["a", "b", "a"]}),
    )
    .await
    .unwrap();
    assert_eq!(durable_commits(&backend) - before, 1);
    let mut counts: Vec<(String, i64)> = backend
        .list_documents("c", None, None)
        .await
        .unwrap()
        .iter()
        .map(|doc| {
            (
                doc["name"].as_str().unwrap().to_string(),
                doc["n"].as_f64().unwrap() as i64,
            )
        })
        .collect();
    counts.sort();
    // The second "a" found the first and updated it: one document each.
    assert_eq!(counts, [("a".to_string(), 2), ("b".to_string(), 1)]);
}

#[tokio::test]
async fn a_failing_row_keeps_and_makes_durable_the_rows_before_it() {
    let dir = TempDir::new();
    let backend = dir.open(false);
    backend
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    backend
        .create_document("c", json!({"_key": "k05"}))
        .await
        .unwrap();
    let before = durable_commits(&backend);
    let failed = write(
        &backend,
        "FOR k IN @keys INSERT {_key: k} INTO c",
        json!({"keys": keys(10)}),
    )
    .await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(durable_commits(&backend) - before, 1);
    let kept = ["k00", "k01", "k02", "k03", "k04", "k05"]
        .map(String::from)
        .to_vec();
    assert_eq!(stored(&backend).await, kept);
    drop(backend);
    assert_eq!(stored(&dir.open(false)).await, kept);
}

#[tokio::test]
async fn a_one_row_statement_commits_once_as_before() {
    let dir = TempDir::new();
    let backend = dir.open(false);
    backend
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    let before = durable_commits(&backend);
    write(&backend, r#"INSERT {_key: "one"} INTO c"#, json!({}))
        .await
        .unwrap();
    assert_eq!(durable_commits(&backend) - before, 1);
}

#[tokio::test]
async fn a_write_outside_a_statement_is_durable_when_it_returns() {
    let dir = TempDir::new();
    let backend = dir.open(false);
    backend
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    let before = durable_commits(&backend);
    for key in ["a", "b", "c"] {
        backend
            .create_document("c", json!({"_key": key}))
            .await
            .unwrap();
    }
    assert_eq!(durable_commits(&backend) - before, 3);
}
