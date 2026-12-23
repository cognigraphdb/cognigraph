//! A vector or text search is the first source of its query, so only planning
//! and the evaluation of its arguments come before it. Materialization reads
//! the shared deadline immediately before the backend's search: a deadline that
//! has passed or a raised cancellation starts no search, and a healthy query
//! starts exactly one.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cognigraph_core::{
    CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result, SearchHit,
    TraversalOpts, TraversalPath, VectorSearchOpts,
};
use serde_json::{Value, json};

use super::materialize_backend;
use crate::executor::run::RunCx;
use crate::executor::{Cancellation, Deadline, ExecutionBudget, ExecutionError};
use crate::parse_and_plan;

/// Counts searches; every other source read is a test failure.
#[derive(Default)]
struct SearchCounter {
    searches: AtomicUsize,
}

#[async_trait]
impl GraphBackend for SearchCounter {
    fn backend_name(&self) -> &str {
        "search-counter"
    }
    async fn vector_search(
        &self,
        _: &str,
        _: &[f64],
        _: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        Ok(vec![SearchHit {
            document: json!({"n": 0}),
            score: 1.0,
            source: None,
        }])
    }
    async fn text_search(
        &self,
        _: &str,
        _: &str,
        _: &[String],
        _: usize,
    ) -> Result<Vec<SearchHit>> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        Ok(vec![SearchHit {
            document: json!({"n": 0}),
            score: 1.0,
            source: None,
        }])
    }
    async fn list_documents(
        &self,
        _: &str,
        _: Option<usize>,
        _: Option<usize>,
    ) -> Result<Vec<Value>> {
        unimplemented!()
    }
    async fn traverse(&self, _: &str, _: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        unimplemented!()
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

const QUERIES: [&str; 5] = [
    "FOR v IN VECTOR_SEARCH(a, [1.0, 0.0]) RETURN v",
    "FOR v IN VECTOR_SEARCH(a, [1.0, 0.0]) FILTER v._score >= 0.5 LIMIT 2 RETURN v",
    "FOR v IN VECTOR_SEARCH(a, [1.0, 0.0]) FOR x IN [1, 2] RETURN [v, x]",
    "FOR v IN TEXT_SEARCH(a, \"x\", [\"t\"]) RETURN v",
    "FOR v IN TEXT_SEARCH(a, \"x\", [\"t\"]) FILTER v._score > 0.5 LIMIT 2 RETURN v",
];

/// Materialize `query` under `deadline`; the number of searches started.
async fn searches(
    query: &str,
    deadline: Deadline,
) -> (std::result::Result<(), ExecutionError>, usize) {
    let plan = parse_and_plan(query).unwrap();
    let backend = SearchCounter::default();
    let bind_vars = HashMap::new();
    let budget = ExecutionBudget::unlimited();
    let cx = RunCx::new(&bind_vars, deadline, &budget);
    let result = materialize_backend(&plan, &backend, &cx).await.map(|_| ());
    (result, backend.searches.load(Ordering::SeqCst))
}

#[tokio::test]
async fn a_passed_deadline_starts_no_search() {
    for query in QUERIES {
        let deadline = Deadline {
            at: Some(Instant::now() - Duration::from_millis(1)),
            cancellation: None,
        };
        assert_eq!(
            searches(query, deadline).await,
            (Err(ExecutionError::TimeBudgetExceeded), 0),
            "{query}"
        );
    }
}

#[tokio::test]
async fn a_raised_cancellation_starts_no_search() {
    for query in QUERIES {
        let cancellation = Cancellation::new();
        cancellation.cancel();
        let deadline = Deadline::start(&ExecutionBudget::unlimited(), Some(&cancellation));
        assert_eq!(
            searches(query, deadline).await,
            (Err(ExecutionError::Cancelled), 0),
            "{query}"
        );
    }
}

#[tokio::test]
async fn a_healthy_query_starts_one_search() {
    for query in QUERIES {
        let cancellation = Cancellation::new();
        let budget = ExecutionBudget {
            time_budget_ms: Some(60_000),
            ..ExecutionBudget::unlimited()
        };
        let deadline = Deadline::start(&budget, Some(&cancellation));
        assert_eq!(searches(query, deadline).await, (Ok(()), 1), "{query}");
        assert_eq!(
            searches(query, Deadline::none()).await,
            (Ok(()), 1),
            "{query}"
        );
    }
}
