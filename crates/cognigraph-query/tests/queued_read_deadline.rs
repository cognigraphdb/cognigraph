//! A round sends its `DOCUMENT()` lookups and correlated traversals several
//! at a time. A read waiting its turn is sent only if the query still has
//! time and has not been cancelled when its turn comes: when the first read
//! uses up the budget or cancels the query, no other read of the round
//! starts. Healthy reads of a round still run together.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use cognigraph_core::{
    CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result, SearchHit,
    TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_query::{
    Cancellation, Control, ExecutionBudget, ExecutionError, QueryMode,
    parse_and_execute_backend_controlled,
};
use serde_json::{Value, json};
use tokio::sync::Barrier;

/// What the first read does once it has started.
enum First {
    /// Blocks its thread for this long: the deadline is wall-clock time and
    /// a read in progress is not interrupted.
    Sleep(Duration),
    /// Raises the query's cancellation.
    Cancel(Cancellation),
    /// Nothing; every read waits on `barrier` before it answers, so the
    /// query finishes only if the round's reads are in flight together.
    Together(Barrier),
}

struct Reads {
    first: First,
    started: Mutex<Vec<String>>,
}

impl Reads {
    fn new(first: First) -> Self {
        Self {
            first,
            started: Mutex::new(Vec::new()),
        }
    }

    async fn start(&self, read: String) {
        let is_first = {
            let mut started = self.started.lock().unwrap();
            started.push(read);
            started.len() == 1
        };
        match &self.first {
            First::Sleep(time) if is_first => std::thread::sleep(*time),
            First::Cancel(cancellation) if is_first => cancellation.cancel(),
            First::Together(barrier) => {
                barrier.wait().await;
            }
            _ => {}
        }
    }

    fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }
}

#[async_trait]
impl GraphBackend for Reads {
    fn backend_name(&self) -> &str {
        "reads"
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.start(format!("get {collection}/{key}")).await;
        Ok(Some(
            json!({"_key": key, "_id": format!("{collection}/{key}")}),
        ))
    }
    async fn traverse(&self, start: &str, _: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        self.start(format!("traverse {start}")).await;
        Ok(Vec::new())
    }
    async fn list_documents(
        &self,
        _: &str,
        _: Option<usize>,
        _: Option<usize>,
    ) -> Result<Vec<Value>> {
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
    async fn create_document(&self, _: &str, _: Value) -> Result<DocumentId> {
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

/// Statements whose round sends four reads, and the first of them.
const ROUNDS: [(&str, &str); 4] = [
    (
        r#"RETURN DOCUMENT(["a/1", "a/2", "a/3", "a/4"])"#,
        "get a/1",
    ),
    (
        r#"FOR k IN ["a/1", "a/2", "a/3", "a/4"] RETURN DOCUMENT(k)._key"#,
        "get a/1",
    ),
    (
        r#"FOR s IN ["a/1", "a/2", "a/3", "a/4"] FOR v IN 1..1 OUTBOUND s e RETURN v"#,
        "traverse a/1",
    ),
    (
        r#"EXPLAIN ANALYZE FOR s IN ["a/1", "a/2", "a/3", "a/4"] FOR v IN 1..1 OUTBOUND s e RETURN v"#,
        "traverse a/1",
    ),
];

async fn run(
    backend: &Reads,
    query: &str,
    budget: ExecutionBudget,
    cancellation: &Cancellation,
) -> std::result::Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_controlled(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadOnly,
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

/// Runs `query` with a first read that outlasts the budget, and returns the
/// reads it started. Parsing counts against the budget, so a stalled machine
/// can use it up before the first read. Such an attempt shows nothing about
/// the reads after it and is repeated with twice the budget; a query that
/// still starts no read at the largest budget returns none.
async fn started_before_the_budget_ran_out(query: &str) -> Vec<String> {
    let mut budget_ms = 25;
    loop {
        // The sleep is four times the budget, so the budget has passed when
        // the read returns, however the clock runs.
        let backend = Reads::new(First::Sleep(Duration::from_millis(4 * budget_ms)));
        let result = run(
            &backend,
            query,
            time_budget(budget_ms),
            &Cancellation::new(),
        )
        .await;
        assert_eq!(result, Err(ExecutionError::TimeBudgetExceeded), "{query}");
        let started = backend.started();
        if !started.is_empty() || budget_ms >= 1_600 {
            return started;
        }
        budget_ms *= 2;
    }
}

#[tokio::test]
async fn a_first_read_that_uses_up_the_budget_starts_no_other() {
    let mut wrong = Vec::new();
    for (query, first) in ROUNDS {
        let started = started_before_the_budget_ran_out(query).await;
        if started != [first] {
            wrong.push(format!("{query}: started {started:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test]
async fn a_first_read_that_cancels_the_query_starts_no_other() {
    let mut wrong = Vec::new();
    for (query, first) in ROUNDS {
        let cancellation = Cancellation::new();
        let backend = Reads::new(First::Cancel(cancellation.clone()));
        let result = run(&backend, query, ExecutionBudget::unlimited(), &cancellation).await;
        assert_eq!(result, Err(ExecutionError::Cancelled), "{query}");
        if backend.started() != [first] {
            wrong.push(format!("{query}: started {:?}", backend.started()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test]
async fn healthy_reads_of_a_round_are_in_flight_together() {
    for (query, _) in ROUNDS {
        // Each read answers only once all four have started.
        let backend = Reads::new(First::Together(Barrier::new(4)));
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            run(&backend, query, time_budget(60_000), &Cancellation::new()),
        )
        .await
        .unwrap_or_else(|_| panic!("{query}: the reads were not in flight together"));
        assert!(result.is_ok(), "{query}: {result:?}");
        let mut started = backend.started();
        started.sort();
        assert_eq!(started.len(), 4, "{query}: {started:?}");
    }
}
