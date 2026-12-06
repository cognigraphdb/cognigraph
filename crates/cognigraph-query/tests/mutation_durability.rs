//! A CGQL statement that writes many rows runs them inside one
//! deferred-durability scope: each write may defer making itself durable,
//! and the statement makes them durable together at its end, also when a row
//! fails. A failure to make them durable fails the statement.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use cognigraph_core::durability::{DurableSync, defer_commit, durability_deferred};
use cognigraph_core::{
    CogniGraphError, CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_query::{ExecutionBudget, QueryMode, parse_and_execute_backend_with_options};
use serde_json::{Value, json};

/// Counts the times it was made durable; fails when told to.
#[derive(Default)]
struct Sync {
    made_durable: AtomicUsize,
    fail: bool,
}

impl DurableSync for Sync {
    fn make_durable(&self) -> Result<()> {
        self.made_durable.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(CogniGraphError::BackendError("disk full".into()));
        }
        Ok(())
    }
}

/// Records, per insert, whether it ran with deferred durability; the insert
/// of `fail_key` fails.
struct Backend {
    sync: Arc<Sync>,
    deferred: Mutex<Vec<bool>>,
    fail_key: Option<&'static str>,
}

impl Backend {
    fn new(fail_sync: bool, fail_key: Option<&'static str>) -> Self {
        Self {
            sync: Arc::new(Sync {
                fail: fail_sync,
                ..Sync::default()
            }),
            deferred: Mutex::new(Vec::new()),
            fail_key,
        }
    }
    fn made_durable(&self) -> usize {
        self.sync.made_durable.load(Ordering::SeqCst)
    }
    fn deferred(&self) -> Vec<bool> {
        self.deferred.lock().unwrap().clone()
    }
}

async fn insert(backend: &Backend, keys: &[&str]) -> std::result::Result<Vec<Value>, String> {
    let binds = HashMap::from([("keys".to_string(), json!(keys))]);
    parse_and_execute_backend_with_options(
        "FOR k IN @keys INSERT {_key: k} INTO c",
        backend,
        &binds,
        QueryMode::ReadWrite,
        ExecutionBudget::default(),
    )
    .await
    .map_err(|err| err.to_string())
}

#[tokio::test]
async fn a_many_row_statement_defers_every_row_and_makes_them_durable_once() {
    let backend = Backend::new(false, None);
    insert(&backend, &["a", "b", "c"]).await.unwrap();
    assert_eq!(backend.deferred(), [true, true, true]);
    assert_eq!(backend.made_durable(), 1);
    // The scope ended with the statement.
    assert!(!durability_deferred());
}

#[tokio::test]
async fn a_one_row_statement_does_not_defer() {
    let backend = Backend::new(false, None);
    insert(&backend, &["a"]).await.unwrap();
    assert_eq!(backend.deferred(), [false]);
    assert_eq!(backend.made_durable(), 0);
}

#[tokio::test]
async fn a_failing_row_is_the_error_and_the_rows_before_it_are_made_durable() {
    let backend = Backend::new(true, Some("c"));
    let err = insert(&backend, &["a", "b", "c", "d"]).await.unwrap_err();
    // The row's own error wins over the failure to make the rows durable.
    assert!(err.contains("key c exists"), "{err}");
    assert_eq!(backend.deferred(), [true, true, true]);
    assert_eq!(backend.made_durable(), 1);
}

#[tokio::test]
async fn a_failure_to_make_the_rows_durable_fails_the_statement() {
    let backend = Backend::new(true, None);
    let err = insert(&backend, &["a", "b"]).await.unwrap_err();
    assert!(err.contains("disk full"), "{err}");
    assert_eq!(backend.made_durable(), 1);
}

#[async_trait]
impl GraphBackend for Backend {
    fn backend_name(&self) -> &str {
        "deferring"
    }

    async fn create_document(&self, _: &str, doc: Value) -> Result<DocumentId> {
        self.deferred.lock().unwrap().push(durability_deferred());
        let key = doc["_key"].as_str().unwrap_or_default().to_string();
        if self.fail_key == Some(key.as_str()) {
            return Err(CogniGraphError::DocumentConflict(format!(
                "key {key} exists"
            )));
        }
        let sync = self.sync.clone();
        defer_commit(Arc::as_ptr(&self.sync) as usize, move || sync);
        Ok(DocumentId {
            collection: "c".into(),
            key,
        })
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
    async fn list_documents(
        &self,
        _: &str,
        _: Option<usize>,
        _: Option<usize>,
    ) -> Result<Vec<Value>> {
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
