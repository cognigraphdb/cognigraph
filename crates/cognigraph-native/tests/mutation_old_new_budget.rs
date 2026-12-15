//! On Native, a mutation whose `RETURN` reads `OLD` or `NEW` is refused
//! before its row is written when the budget cannot hold that document, in
//! every storage mode.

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
            "cognigraph-native-mutation-old-new-{}",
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
            vec![json!({"_key": "b", "n": 1, "pad": "x".repeat(8192)})],
        )
        .unwrap();
    backend
}

async fn run(
    backend: &NativeBackend,
    query: &str,
    bytes: Option<u64>,
) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadWrite,
        ExecutionBudget {
            max_memory_bytes: bytes,
            ..ExecutionBudget::unlimited()
        },
    )
    .await
}

#[tokio::test]
async fn a_document_past_the_memory_budget_is_not_written() {
    let grow = format!("{{more: \"{}\"}}", "y".repeat(8192));
    for mode in ["memory", "resident", "paged"] {
        for (mutation, small, answer) in [
            (
                r#"UPDATE "b" WITH {n: 3} IN m RETURN OLD.n"#.to_string(),
                2048,
                json!(1),
            ),
            (
                r#"UPDATE "b" WITH {n: 3} IN m RETURN NEW.n"#.to_string(),
                2048,
                json!(3),
            ),
            (
                r#"REPLACE "b" WITH {n: 3} IN m RETURN OLD.n"#.to_string(),
                2048,
                json!(1),
            ),
            (
                r#"REMOVE "b" IN m RETURN OLD.n"#.to_string(),
                2048,
                json!(1),
            ),
            // The stored document fits; the one the update leaves does not.
            (
                format!(r#"UPDATE "b" WITH {grow} IN m RETURN NEW.n"#),
                12 * 1024,
                json!(1),
            ),
        ] {
            let label = format!("{mode}: {}", &mutation[..24]);
            let dir = TempDir::new();
            let backend = open(&dir, mode).await;
            let before = backend.get_document("m", "b").await.unwrap();
            assert_eq!(
                run(&backend, &mutation, Some(small)).await,
                Err(ExecutionError::MemoryBudgetExceeded(small)),
                "{label}"
            );
            let after = backend.get_document("m", "b").await.unwrap();
            assert_eq!(after, before, "{label}");
            assert_eq!(
                run(&backend, &mutation, Some(64 * 1024)).await,
                Ok(vec![answer]),
                "{label}"
            );
            let after = backend.get_document("m", "b").await.unwrap();
            assert_ne!(after, before, "{label}");
        }
    }
}
