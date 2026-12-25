//! A query whose time runs out, or that is cancelled, while one source is
//! being read starts no further source read: not a second scan, not a scan
//! inside a subquery, not a traversal or a vector search. A query whose
//! time is already gone when its first source would be read (planning used
//! it up) reads no source at all, a vector search included. A query with
//! time left reads every source as before.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use cognigraph_core::{
    CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_query::{
    Cancellation, Control, ExecutionBudget, ExecutionError, QueryMode,
    parse_and_execute_backend_controlled,
};
use serde_json::{Value, json};

/// Every collection holds the same eight documents. The query's first read
/// takes `delay`, and raises `cancel_during` when given. Records every read
/// as (source, rows returned).
struct SlowBackend {
    delay: Duration,
    cancel_during: Option<Cancellation>,
    reads: Mutex<Vec<(String, usize)>>,
}

impl SlowBackend {
    fn new(delay: Duration, cancel_during: Option<Cancellation>) -> Self {
        Self {
            delay,
            cancel_during,
            reads: Mutex::new(Vec::new()),
        }
    }

    fn read(&self, source: &str, rows: Vec<Value>) -> Vec<Value> {
        let mut reads = self.reads.lock().unwrap();
        if reads.is_empty() {
            // Blocks the thread: the deadline is wall-clock time, and the
            // executor cannot interrupt a backend call in progress.
            std::thread::sleep(self.delay);
            if let Some(cancellation) = &self.cancel_during {
                cancellation.cancel();
            }
        }
        reads.push((source.to_string(), rows.len()));
        rows
    }

    fn reads(&self) -> Vec<(String, usize)> {
        std::mem::take(&mut *self.reads.lock().unwrap())
    }

    fn docs(collection: &str) -> Vec<Value> {
        (0..8)
            .map(|n| json!({"_key": format!("k{n}"), "_id": format!("{collection}/k{n}"), "n": n}))
            .collect()
    }
}

#[async_trait]
impl GraphBackend for SlowBackend {
    fn backend_name(&self) -> &str {
        "slow"
    }

    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        _offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows = Self::docs(collection)
            .into_iter()
            .take(limit.unwrap_or(usize::MAX))
            .collect();
        Ok(self.read(collection, rows))
    }

    async fn list_documents_filtered(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        _fields: Option<&[String]>,
        limit: Option<usize>,
        _offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows = Self::docs(collection)
            .into_iter()
            .filter(|doc| predicates.iter().all(|p| p.matches(doc)))
            .take(limit.unwrap_or(usize::MAX))
            .collect();
        Ok(self.read(collection, rows))
    }

    async fn traverse(&self, start: &str, _: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        self.read(&format!("traverse {start}"), Vec::new());
        Ok(Vec::new())
    }

    async fn vector_search(
        &self,
        collection: &str,
        _: &[f64],
        _: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        let hits = self.read(&format!("vector {collection}"), vec![json!({"n": 0})]);
        Ok(hits
            .into_iter()
            .map(|document| SearchHit {
                document,
                score: 1.0,
                source: None,
            })
            .collect())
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

/// Statements that read two sources: the first, then the second.
const STATEMENTS: [(&str, &str, &str); 7] = [
    ("FOR x IN a FOR y IN b RETURN [x.n, y.n]", "a", "b"),
    (
        "FOR x IN a FOR y IN b FILTER y.n == 3 RETURN [x.n, y.n]",
        "a",
        "b",
    ),
    (
        "FOR x IN a LET ys = (FOR y IN b RETURN y.n) RETURN [x.n, ys]",
        "a",
        "b",
    ),
    (
        "LET xs = (FOR x IN a RETURN x.n) FOR y IN b RETURN [xs, y.n]",
        "a",
        "b",
    ),
    (
        "FOR x IN a FOR v IN 1..1 OUTBOUND \"b/k0\" e RETURN [x.n, v]",
        "a",
        "traverse b/k0",
    ),
    (
        "FOR v IN VECTOR_SEARCH(a, [1.0, 0.0]) FOR y IN b RETURN [v.n, y.n]",
        "vector a",
        "b",
    ),
    (
        "FOR v IN 1..1 OUTBOUND \"a/k0\" e FOR y IN b RETURN [v, y.n]",
        "traverse a/k0",
        "b",
    ),
];

async fn run(
    backend: &SlowBackend,
    query: &str,
    budget: ExecutionBudget,
    cancellation: &Cancellation,
) -> std::result::Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_controlled(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadWrite,
        budget,
        Control {
            cancellation: Some(cancellation),
            ..Control::default()
        },
    )
    .await
}

fn time_budget(ms: u64) -> ExecutionBudget {
    ExecutionBudget {
        time_budget_ms: Some(ms),
        ..ExecutionBudget::unlimited()
    }
}

/// The sources read, without their row counts.
fn sources(backend: &SlowBackend) -> Vec<String> {
    backend
        .reads()
        .into_iter()
        .map(|(source, _)| source)
        .collect()
}

/// Runs `query` with a first source that outlasts the budget, and returns the
/// sources it read. Parsing counts against the budget, so a stalled machine
/// can use it up before the first source. Such an attempt shows nothing about
/// the sources after it and is repeated with twice the budget; a query that
/// still reads no source at the largest budget returns none.
async fn read_before_the_budget_ran_out(query: &str) -> Vec<String> {
    let mut budget_ms = 25;
    loop {
        let backend = SlowBackend::new(Duration::from_millis(4 * budget_ms), None);
        let result = run(
            &backend,
            query,
            time_budget(budget_ms),
            &Cancellation::new(),
        )
        .await;
        assert_eq!(result, Err(ExecutionError::TimeBudgetExceeded), "{query}");
        let read = sources(&backend);
        if !read.is_empty() || budget_ms >= 1_600 {
            return read;
        }
        budget_ms *= 2;
    }
}

#[tokio::test]
async fn a_query_out_of_time_after_one_source_reads_no_other() {
    for (query, first, _) in STATEMENTS {
        assert_eq!(
            read_before_the_budget_ran_out(query).await,
            [first],
            "{query}"
        );
    }
}

#[tokio::test]
async fn a_query_cancelled_during_one_source_reads_no_other() {
    for (query, first, _) in STATEMENTS {
        let cancellation = Cancellation::new();
        let backend = SlowBackend::new(Duration::ZERO, Some(cancellation.clone()));
        let result = run(&backend, query, ExecutionBudget::unlimited(), &cancellation).await;
        assert_eq!(result, Err(ExecutionError::Cancelled), "{query}");
        assert_eq!(sources(&backend), [first], "{query}");
    }
}

#[tokio::test]
async fn a_mutation_out_of_time_after_one_source_reads_no_other() {
    // A mutation reads its sources the same way; nothing is written.
    let query = "FOR x IN a LET ys = (FOR y IN b RETURN y.n) INSERT {n: x.n} INTO c";
    assert_eq!(read_before_the_budget_ran_out(query).await, ["a"]);
}

#[tokio::test]
async fn a_query_with_time_left_reads_every_source() {
    for (query, first, second) in STATEMENTS {
        let backend = SlowBackend::new(Duration::from_millis(5), None);
        let result = run(&backend, query, time_budget(10_000), &Cancellation::new()).await;
        assert!(result.is_ok(), "{query}: {result:?}");
        assert_eq!(sources(&backend), [first, second], "{query}");
    }
    // The two-scan join returns all 64 pairs.
    let backend = SlowBackend::new(Duration::from_millis(5), None);
    let rows = run(
        &backend,
        STATEMENTS[0].0,
        time_budget(10_000),
        &Cancellation::new(),
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 64);
    assert_eq!(
        backend.reads(),
        [("a".to_string(), 8), ("b".to_string(), 8)]
    );
}

/// Statements with one read.
const SINGLE: [(&str, &str); 4] = [
    (
        "FOR v IN VECTOR_SEARCH(a, [1.0, 0.0]) RETURN v.n",
        "vector a",
    ),
    (
        "EXPLAIN ANALYZE FOR v IN VECTOR_SEARCH(a, [1.0, 0.0]) RETURN v.n",
        "vector a",
    ),
    (
        "FOR v IN VECTOR_SEARCH(a, [1.0, 0.0]) LIMIT 1 RETURN v.n",
        "vector a",
    ),
    ("FOR x IN a RETURN x.n", "a"),
];

#[tokio::test]
async fn a_query_whose_time_is_gone_before_its_first_read_reads_nothing() {
    // A zero budget has passed by the time planning ends, whatever the
    // clock: no timing assumption.
    for (query, _) in SINGLE {
        let backend = SlowBackend::new(Duration::ZERO, None);
        let result = run(&backend, query, time_budget(0), &Cancellation::new()).await;
        assert_eq!(result, Err(ExecutionError::TimeBudgetExceeded), "{query}");
        assert_eq!(sources(&backend), Vec::<String>::new(), "{query}");
    }
}

#[tokio::test]
async fn a_cancelled_query_reads_nothing_and_a_healthy_one_reads_once() {
    for (query, only) in SINGLE {
        let cancellation = Cancellation::new();
        cancellation.cancel();
        let backend = SlowBackend::new(Duration::ZERO, None);
        let result = run(&backend, query, ExecutionBudget::unlimited(), &cancellation).await;
        assert_eq!(result, Err(ExecutionError::Cancelled), "{query}");
        assert_eq!(sources(&backend), Vec::<String>::new(), "{query}");
        let backend = SlowBackend::new(Duration::ZERO, None);
        let result = run(&backend, query, time_budget(10_000), &Cancellation::new()).await;
        assert!(result.is_ok(), "{query}: {result:?}");
        assert_eq!(sources(&backend), [only], "{query}");
    }
}
