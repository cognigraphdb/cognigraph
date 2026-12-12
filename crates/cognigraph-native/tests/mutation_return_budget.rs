//! A mutation's `RETURN` values are kept until the statement answers, so
//! they count against the memory budget the way a read's results do. Each
//! row is still written before its value is computed: a statement refused
//! by the budget keeps the rows it wrote, its last one included, and they
//! survive a reopen.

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
            "cognigraph-native-mutation-return-budget-{}",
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

fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    match mode {
        "memory" => NativeBackend::new(),
        "resident" => NativeBackend::open(&path).unwrap(),
        _ => NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
            .unwrap(),
    }
}

const MODES: [&str; 3] = ["memory", "resident", "paged"];
const BUDGET: u64 = 8192;

async fn run(
    backend: &NativeBackend,
    query: &str,
    bind_vars: &HashMap<String, Value>,
    max_memory_bytes: Option<u64>,
) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        bind_vars,
        QueryMode::ReadWrite,
        ExecutionBudget {
            max_memory_bytes,
            ..ExecutionBudget::unlimited()
        },
    )
    .await
}

async fn keys(backend: &NativeBackend, collection: &str) -> Vec<Value> {
    run(
        backend,
        &format!("FOR d IN {collection} SORT d._key RETURN d._key"),
        &HashMap::new(),
        None,
    )
    .await
    .unwrap()
}

fn text() -> HashMap<String, Value> {
    HashMap::from([("text".to_string(), json!("t".repeat(4096)))])
}

#[tokio::test]
async fn returned_strings_count_like_a_read_s_results() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        backend
            .ensure_collection("c", CollectionType::Document)
            .await
            .unwrap();
        // The read is refused: four 4 KiB results under 8 KiB.
        assert_eq!(
            run(
                &backend,
                "FOR k IN [1, 2, 3, 4] RETURN @text",
                &text(),
                Some(BUDGET)
            )
            .await,
            Err(ExecutionError::MemoryBudgetExceeded(BUDGET)),
            "{mode}"
        );
        // So is the mutation, after the second row: its value is the one
        // that does not fit, computed once the row is written.
        assert_eq!(
            run(
                &backend,
                "FOR k IN [1, 2, 3, 4] INSERT {_key: TO_STRING(k)} INTO c RETURN @text",
                &text(),
                Some(BUDGET)
            )
            .await,
            Err(ExecutionError::MemoryBudgetExceeded(BUDGET)),
            "{mode}"
        );
        assert_eq!(
            keys(&backend, "c").await,
            [json!("1"), json!("2")],
            "{mode}"
        );
        if mode != "memory" {
            drop(backend);
            let reopened = open(&dir, mode);
            assert_eq!(
                keys(&reopened, "c").await,
                [json!("1"), json!("2")],
                "{mode} reopened"
            );
        }
    }
}

#[tokio::test]
async fn returned_documents_count_and_small_results_still_fit() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        for name in ["c", "d"] {
            backend
                .ensure_collection(name, CollectionType::Document)
                .await
                .unwrap();
        }
        // NEW holds the 4 KiB text and is kept. The second row's document,
        // built from the same 4 KiB, then does not fit: the statement stops
        // before writing it.
        assert_eq!(
            run(
                &backend,
                "FOR k IN [1, 2, 3, 4] INSERT {_key: TO_STRING(k), text: @text} INTO d RETURN NEW",
                &text(),
                Some(BUDGET)
            )
            .await,
            Err(ExecutionError::MemoryBudgetExceeded(BUDGET)),
            "{mode}"
        );
        assert_eq!(keys(&backend, "d").await, [json!("1")], "{mode}");
        // Small results under the same budget: every row written and returned.
        let returned = run(
            &backend,
            "FOR k IN [1, 2, 3, 4] INSERT {_key: TO_STRING(k)} INTO c RETURN NEW._key",
            &HashMap::new(),
            Some(BUDGET),
        )
        .await
        .unwrap();
        assert_eq!(
            returned,
            [json!("1"), json!("2"), json!("3"), json!("4")],
            "{mode}"
        );
        // Without a budget the large results are all returned.
        let returned = run(
            &backend,
            "FOR k IN [5, 6, 7, 8] INSERT {_key: TO_STRING(k)} INTO c RETURN @text",
            &text(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(returned.len(), 4, "{mode}");
    }
}

#[tokio::test]
async fn the_last_row_s_result_is_checked_too() {
    // An object of eighty numbers is built without reading anything large,
    // so only keeping it can pass the budget: about 13 KiB against 8 KiB.
    let fields: Vec<String> = (0..80).map(|n| format!("f{n}: {n}")).collect();
    let object = format!("{{{}}}", fields.join(", "));
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        backend
            .ensure_collection("c", CollectionType::Document)
            .await
            .unwrap();
        // The read is refused, and so is the one-row mutation, its row
        // written.
        assert_eq!(
            run(
                &backend,
                &format!("RETURN {object}"),
                &HashMap::new(),
                Some(BUDGET)
            )
            .await,
            Err(ExecutionError::MemoryBudgetExceeded(BUDGET)),
            "{mode}"
        );
        assert_eq!(
            run(
                &backend,
                &format!("INSERT {{_key: \"o\"}} INTO c RETURN {object}"),
                &HashMap::new(),
                Some(BUDGET)
            )
            .await,
            Err(ExecutionError::MemoryBudgetExceeded(BUDGET)),
            "{mode}"
        );
        assert_eq!(keys(&backend, "c").await, [json!("o")], "{mode}");
        // A smaller object fits.
        let small: Vec<String> = (0..20).map(|n| format!("f{n}: {n}")).collect();
        let returned = run(
            &backend,
            &format!(
                "INSERT {{_key: \"p\"}} INTO c RETURN {{{}}}",
                small.join(", ")
            ),
            &HashMap::new(),
            Some(BUDGET),
        )
        .await;
        assert_eq!(returned.map(|r| r.len()), Ok(1), "{mode}");
    }
}
