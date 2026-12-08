//! A scan fetches no more than the source-row budget allows plus the one
//! row that proves it was exceeded, and what it fetches counts against the
//! memory budget, in the first `FOR` and in a later one.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use cognigraph_core::{
    CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

/// Collections of numbered documents; records how many rows each list call
/// returned.
struct CountingBackend {
    sizes: HashMap<&'static str, usize>,
    returned: Mutex<Vec<(String, usize)>>,
}

impl CountingBackend {
    fn new(sizes: &[(&'static str, usize)]) -> Self {
        Self {
            sizes: sizes.iter().copied().collect(),
            returned: Mutex::new(Vec::new()),
        }
    }

    fn docs(&self, collection: &str) -> Vec<Value> {
        let size = self.sizes.get(collection).copied().unwrap_or(0);
        (0..size)
            .map(|n| {
                json!({"_key": format!("k{n}"), "_id": format!("{collection}/k{n}"),
                           "n": n, "pad": "x".repeat(100)})
            })
            .collect()
    }

    fn give(&self, collection: &str, rows: Vec<Value>) -> Vec<Value> {
        self.returned
            .lock()
            .unwrap()
            .push((collection.to_string(), rows.len()));
        rows
    }

    fn fetched(&self) -> Vec<(String, usize)> {
        std::mem::take(&mut *self.returned.lock().unwrap())
    }
}

#[async_trait]
impl GraphBackend for CountingBackend {
    fn backend_name(&self) -> &str {
        "counting"
    }

    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows = self
            .docs(collection)
            .into_iter()
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .collect();
        Ok(self.give(collection, rows))
    }

    async fn list_documents_filtered(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        _fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows = self
            .docs(collection)
            .into_iter()
            .filter(|doc| predicates.iter().all(|p| p.matches(doc)))
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .collect();
        Ok(self.give(collection, rows))
    }

    async fn create_document(&self, _: &str, _: Value) -> Result<DocumentId> {
        unimplemented!()
    }
    async fn get_document(&self, _: &str, _: &str) -> Result<Option<Value>> {
        unimplemented!()
    }
    async fn update_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        unimplemented!()
    }
    async fn replace_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        unimplemented!()
    }
    async fn delete_document(&self, _: &str, _: &str) -> Result<bool> {
        unimplemented!()
    }
    async fn create_edge(&self, _: &str, _: Value) -> Result<DocumentId> {
        unimplemented!()
    }
    async fn upsert_edge(&self, _: &str, _: &str, _: &str, _: &str, _: Value) -> Result<Value> {
        unimplemented!()
    }
    async fn get_edges(&self, _: &str, _: &str, _: Direction) -> Result<Vec<Value>> {
        unimplemented!()
    }
    async fn traverse(&self, _: &str, _: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        unimplemented!()
    }
    async fn vector_search(
        &self,
        _: &str,
        _: &[f64],
        _: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        unimplemented!()
    }
    async fn query(&self, _: &str, _: HashMap<String, Value>) -> Result<Vec<Value>> {
        unimplemented!()
    }
    async fn ensure_collection(&self, _: &str, _: CollectionType) -> Result<()> {
        unimplemented!()
    }
    async fn ensure_index(&self, _: &str, _: &IndexDef) -> Result<()> {
        unimplemented!()
    }
    async fn drop_collection(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
}

async fn run(
    backend: &CountingBackend,
    query: &str,
    budget: ExecutionBudget,
) -> std::result::Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadOnly,
        budget,
    )
    .await
}

fn source_rows(max: u64) -> ExecutionBudget {
    ExecutionBudget {
        max_source_rows: Some(max),
        ..ExecutionBudget::unlimited()
    }
}

fn memory(max: u64) -> ExecutionBudget {
    ExecutionBudget {
        max_memory_bytes: Some(max),
        ..ExecutionBudget::unlimited()
    }
}

#[tokio::test]
async fn a_scan_over_the_row_cap_fetches_one_row_past_it() {
    let backend = CountingBackend::new(&[("big", 10_000), ("small", 3)]);
    for query in [
        "FOR d IN big RETURN d.n",
        "FOR d IN big FILTER d.n >= 0 RETURN d.n",
        "FOR d IN big SORT d.n DESC LIMIT 2 RETURN d.n",
        "FOR d IN big COLLECT g = d.n > 5 RETURN g",
    ] {
        assert_eq!(
            run(&backend, query, source_rows(50)).await,
            Err(ExecutionError::RowBudgetExceeded(50)),
            "{query}"
        );
        assert_eq!(backend.fetched(), [("big".to_string(), 51)], "{query}");
    }
    // A later scan gets what the earlier ones left.
    assert_eq!(
        run(
            &backend,
            "FOR s IN small FOR d IN big RETURN [s.n, d.n]",
            source_rows(50)
        )
        .await,
        Err(ExecutionError::RowBudgetExceeded(50))
    );
    assert_eq!(
        backend.fetched(),
        [("small".to_string(), 3), ("big".to_string(), 48)]
    );
    // Exactly at the cap is allowed and fetches no more than exists.
    let rows = run(&backend, "FOR d IN small RETURN d.n", source_rows(3)).await;
    assert_eq!(rows.map(|r| r.len()), Ok(3));
    assert_eq!(backend.fetched(), [("small".to_string(), 3)]);
    // A LIMIT the scan may take keeps its own, smaller fetch.
    let rows = run(&backend, "FOR d IN big LIMIT 5 RETURN d.n", source_rows(50)).await;
    assert_eq!(rows.map(|r| r.len()), Ok(5));
    assert_eq!(backend.fetched(), [("big".to_string(), 5)]);
    // Without a cap the scan is not limited.
    let rows = run(
        &backend,
        "FOR d IN small RETURN d.n",
        ExecutionBudget::unlimited(),
    )
    .await;
    assert_eq!(rows.map(|r| r.len()), Ok(3));
    assert_eq!(backend.fetched(), [("small".to_string(), 3)]);
}

#[tokio::test]
async fn fetched_documents_count_against_the_memory_budget() {
    let backend = CountingBackend::new(&[("big", 2_000), ("one", 1)]);
    // Each document is a few hundred bytes; 2,000 of them are far over
    // 64 KiB, although the query keeps only small numbers.
    for query in [
        "FOR d IN big FILTER d.n + 0 < 0 RETURN 1",
        "FOR o IN one FOR d IN big FILTER d.n == o.n RETURN 1",
        "FOR o IN one RETURN (FOR d IN big FILTER d.n == o.n RETURN 1)",
    ] {
        assert_eq!(
            run(&backend, query, memory(64 * 1024)).await,
            Err(ExecutionError::MemoryBudgetExceeded(64 * 1024)),
            "{query}"
        );
        assert!(
            run(&backend, query, memory(8 * 1024 * 1024)).await.is_ok(),
            "{query}"
        );
        backend.fetched();
    }
}
