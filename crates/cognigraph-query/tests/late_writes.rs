//! A mutation looks at the clock right before every write. What it reads for
//! the row that it is about to write, as the search of an `UPSERT`, can take
//! until its caller has gone: then nothing is written any more, and the caller
//! can tell that nothing was.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use cognigraph_core::{
    CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts, WriteWatch, WriteWatches,
};
use cognigraph_query::{
    Cancellation, Control, ExecutionBudget, ExecutionError, QueryMode,
    parse_and_execute_backend_controlled,
};
use serde_json::{Value, json};

/// Holds the document `a`. Every read takes `delay` and raises `cancel`.
struct Store {
    delay: Duration,
    cancel: Option<Cancellation>,
    reads: Mutex<usize>,
    writes: Mutex<Vec<&'static str>>,
    watches: WriteWatches,
}

impl Store {
    fn new(delay: Duration, cancel: Option<Cancellation>) -> Self {
        Self {
            delay,
            cancel,
            reads: Mutex::default(),
            writes: Mutex::default(),
            watches: WriteWatches::default(),
        }
    }

    fn read(&self) -> Value {
        // Blocks the thread, as a read of the store does.
        std::thread::sleep(self.delay);
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        *self.reads.lock().unwrap() += 1;
        json!({"_key": "a", "_id": "c/a", "n": 1})
    }

    fn write(&self, what: &'static str) -> Value {
        self.writes.lock().unwrap().push(what);
        json!({"_key": "a", "_id": "c/a", "n": 2})
    }
}

#[async_trait]
impl GraphBackend for Store {
    fn backend_name(&self) -> &str {
        "late"
    }
    async fn watch_writes(&self, collection: &str) -> Result<WriteWatch> {
        Ok(self.watches.start(collection))
    }
    async fn list_documents(
        &self,
        _: &str,
        _: Option<usize>,
        _: Option<usize>,
    ) -> Result<Vec<Value>> {
        Ok(vec![self.read()])
    }
    async fn list_documents_filtered(
        &self,
        _: &str,
        predicates: &[FieldPredicate],
        _: Option<&[String]>,
        _: Option<usize>,
        _: Option<usize>,
    ) -> Result<Vec<Value>> {
        let found = self.read();
        let found = predicates
            .iter()
            .all(|p| p.matches(&found))
            .then_some(found);
        Ok(found.into_iter().collect())
    }
    async fn get_document(&self, _: &str, key: &str) -> Result<Option<Value>> {
        let found = self.read();
        Ok((key == "a").then_some(found))
    }
    async fn create_document(&self, collection: &str, _: Value) -> Result<DocumentId> {
        self.write("create");
        Ok(DocumentId::new(collection, "new"))
    }
    async fn update_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        Ok(self.write("update"))
    }
    async fn replace_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        Ok(self.write("replace"))
    }
    async fn delete_document(&self, _: &str, _: &str) -> Result<bool> {
        self.write("delete");
        Ok(true)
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

/// Each reads the store for the row that it writes.
const WRITES: [(&str, &str); 6] = [
    (
        r#"UPSERT { n: 1 } INSERT { n: 1 } UPDATE { n: 2 } IN c"#,
        "update",
    ),
    (
        r#"UPSERT { n: 9 } INSERT { n: 9 } UPDATE { n: 2 } IN c"#,
        "create",
    ),
    (
        r#"UPSERT { _key: "b" } INSERT { n: 9 } UPDATE { n: 2 } IN c"#,
        "create",
    ),
    (r#"UPDATE "a" WITH { n: 2 } IN c RETURN OLD.n"#, "update"),
    (r#"REPLACE "a" WITH { n: 2 } IN c RETURN OLD.n"#, "replace"),
    (r#"REMOVE "a" IN c RETURN OLD.n"#, "delete"),
];

/// The outcome, and whether it says that it has written.
async fn run(
    store: &Store,
    query: &str,
    time_budget_ms: Option<u64>,
    cancellation: &Cancellation,
) -> (std::result::Result<Vec<Value>, ExecutionError>, bool) {
    let wrote = AtomicBool::new(false);
    let budget = ExecutionBudget {
        time_budget_ms,
        ..ExecutionBudget::unlimited()
    };
    let control = Control {
        cancellation: Some(cancellation),
        attempted_write: Some(&wrote),
        allow: None,
    };
    let binds = HashMap::new();
    let mode = QueryMode::ReadWrite;
    let done =
        parse_and_execute_backend_controlled(query, store, &binds, mode, budget, control).await;
    (done, wrote.load(Ordering::Relaxed))
}

#[tokio::test]
async fn nothing_is_written_once_the_caller_has_gone() {
    for (query, _) in WRITES {
        let cancellation = Cancellation::new();
        let store = Store::new(Duration::ZERO, Some(cancellation.clone()));
        let (done, wrote) = run(&store, query, None, &cancellation).await;
        assert_eq!(done, Err(ExecutionError::Cancelled), "{query}");
        assert_eq!(*store.writes.lock().unwrap(), [""; 0], "{query}");
        assert_eq!(*store.reads.lock().unwrap(), 1, "{query}");
        assert!(!wrote, "{query}");
    }
}

#[tokio::test]
async fn nothing_is_written_once_the_time_is_up() {
    for (query, _) in WRITES {
        let store = Store::new(Duration::from_millis(400), None);
        let (done, wrote) = run(&store, query, Some(200), &Cancellation::new()).await;
        assert_eq!(done, Err(ExecutionError::TimeBudgetExceeded), "{query}");
        assert_eq!(*store.writes.lock().unwrap(), [""; 0], "{query}");
        assert!(!wrote, "{query}");
    }
}

#[tokio::test]
async fn a_row_that_is_refused_before_its_write_has_not_written() {
    for query in [
        r#"INSERT { n: 1 + "x" } INTO c"#,
        r#"UPSERT {} INSERT { n: 9 } UPDATE { n: 2 } IN c"#,
        r#"UPDATE 5 WITH { n: 2 } IN c"#,
        r#"REMOVE "other/a" IN c"#,
    ] {
        let store = Store::new(Duration::ZERO, None);
        let (done, wrote) = run(&store, query, None, &Cancellation::new()).await;
        assert!(done.is_err(), "{query}");
        assert_eq!(*store.writes.lock().unwrap(), [""; 0], "{query}");
        assert!(!wrote, "{query}");
    }
}

#[tokio::test]
async fn what_has_time_is_written_and_says_so() {
    let insert = [(r#"INSERT { n: 1 } INTO c"#, "create")];
    for (query, write) in WRITES.into_iter().chain(insert) {
        let store = Store::new(Duration::ZERO, None);
        let (done, wrote) = run(&store, query, Some(60_000), &Cancellation::new()).await;
        assert!(done.is_ok(), "{query}: {done:?}");
        assert_eq!(*store.writes.lock().unwrap(), [write], "{query}");
        assert!(wrote, "{query}");
    }
}
