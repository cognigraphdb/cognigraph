//! On Native, an `UPSERT` whose search has a `null` field reads its
//! candidates within the query's budgets: candidates past the memory budget
//! or the source-row cap refuse the statement before the row is written,
//! and a search within them still tells an explicit `null` from an absent
//! field. A candidate found by `_key` is held to the memory budget too.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-upsert-null-budget-{}",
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

const MODES: [&str; 3] = ["memory", "resident", "paged"];
const UPSERT: &str = "UPSERT {f: null} INSERT {_key: \"z\"} UPDATE {n: 2} IN m RETURN NEW.n";

/// Four documents without `f`, each holding 4 KiB of text.
async fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    let backend = match mode {
        "memory" => NativeBackend::new(),
        "resident" => NativeBackend::open(&path).unwrap(),
        _ => NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
            .unwrap(),
    };
    backend
        .ensure_collection("m", CollectionType::Document)
        .await
        .unwrap();
    backend
        .bulk_insert(
            "m",
            (1..=4)
                .map(|k| json!({"_key": k.to_string(), "n": 1, "text": "t".repeat(4096)}))
                .collect(),
        )
        .unwrap();
    backend
}

async fn run(
    backend: &NativeBackend,
    query: &str,
    budget: ExecutionBudget,
) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadWrite,
        budget,
    )
    .await
}

async fn keys(backend: &NativeBackend) -> Vec<Value> {
    run(
        backend,
        "FOR d IN m SORT d._key RETURN d._key",
        ExecutionBudget::unlimited(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn null_search_candidates_past_the_budgets_write_nothing() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        let refused = [
            (
                ExecutionBudget {
                    max_memory_bytes: Some(8192),
                    ..ExecutionBudget::unlimited()
                },
                ExecutionError::MemoryBudgetExceeded(8192),
            ),
            (
                ExecutionBudget {
                    max_source_rows: Some(2),
                    ..ExecutionBudget::unlimited()
                },
                ExecutionError::RowBudgetExceeded(2),
            ),
        ];
        for (budget, error) in refused {
            assert_eq!(run(&backend, UPSERT, budget).await, Err(error), "{mode}");
            let keys = keys(&backend).await;
            assert_eq!(keys, ["1", "2", "3", "4"], "{mode}");
        }
        // Within the budgets the absent fields do not match: it inserts.
        assert_eq!(
            run(&backend, UPSERT, ExecutionBudget::unlimited()).await,
            Ok(vec![Value::Null]),
            "{mode}"
        );
        assert_eq!(keys(&backend).await, ["1", "2", "3", "4", "z"], "{mode}");
    }
}

#[tokio::test]
async fn a_null_search_within_the_cap_updates_the_explicit_null() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        run(
            &backend,
            "INSERT {_key: \"e\", f: null} INTO m",
            ExecutionBudget::unlimited(),
        )
        .await
        .unwrap();
        // Five candidates: a cap of four is refused, five finds `e`.
        let cap = |rows| ExecutionBudget {
            max_source_rows: Some(rows),
            ..ExecutionBudget::unlimited()
        };
        assert_eq!(
            run(&backend, UPSERT, cap(4)).await,
            Err(ExecutionError::RowBudgetExceeded(4)),
            "{mode}"
        );
        assert_eq!(
            run(&backend, UPSERT, cap(5)).await,
            Ok(vec![json!(2)]),
            "{mode}"
        );
        assert_eq!(keys(&backend).await, ["1", "2", "3", "4", "e"], "{mode}");
    }
}

/// A stored document found by `_key` counts like one found by a scan: over
/// the budget nothing is written, whether or not the rest of the search
/// matches it.
#[tokio::test]
async fn a_keyed_candidate_past_the_memory_budget_writes_nothing() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        let memory = |bytes| ExecutionBudget {
            max_memory_bytes: Some(bytes),
            ..ExecutionBudget::unlimited()
        };
        let stored = "FOR d IN m SORT d._key RETURN [d._key, d.n]";
        for (search, answer, changed) in [
            (r#"{_key: "1"}"#, json!(3), json!(["1", 3])),
            (r#"{_key: "2", n: 1}"#, json!(3), json!(["2", 3])),
            (r#"{_key: "3", f: null}"#, Value::Null, json!(["z", null])),
        ] {
            let query =
                format!("UPSERT {search} INSERT {{_key: \"z\"}} UPDATE {{n: 3}} IN m RETURN NEW.n");
            let unchanged = run(&backend, stored, ExecutionBudget::unlimited())
                .await
                .unwrap();
            assert_eq!(
                run(&backend, &query, memory(2048)).await,
                Err(ExecutionError::MemoryBudgetExceeded(2048)),
                "{mode}: {search}"
            );
            let after = run(&backend, stored, ExecutionBudget::unlimited())
                .await
                .unwrap();
            assert_eq!(after, unchanged, "{mode}: {search}");
            assert_eq!(
                run(&backend, &query, memory(8192)).await,
                Ok(vec![answer]),
                "{mode}: {search}"
            );
            let after = run(&backend, stored, ExecutionBudget::unlimited())
                .await
                .unwrap();
            assert!(after.contains(&changed), "{mode}: {search}: {after:?}");
        }
    }
}
