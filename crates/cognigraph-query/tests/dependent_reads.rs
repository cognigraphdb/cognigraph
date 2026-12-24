//! Reads a query discovers mid-row (`DOCUMENT()` and correlated traversals)
//! resolve however deep the query chains them, and the ids one round
//! discovers are fetched together rather than one awaited call at a time.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use cognigraph_core::{
    CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result, SearchHit,
    TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_query::parse_and_execute_backend;
use serde_json::{Value, json};

/// `n/<k>` links to `n/<k+1>` through one `knows` edge and its `ref` field;
/// `persons` holds `n/0`, `n/100` and `n/200`. Each lookup yields to the
/// runtime a few times while it counts how many lookups are in flight.
#[derive(Default)]
struct ChainBackend {
    in_flight: AtomicUsize,
    most_in_flight: AtomicUsize,
    fetches: Mutex<Vec<String>>,
    traversals: Mutex<Vec<String>>,
}

impl ChainBackend {
    async fn visit(&self) {
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_in_flight.fetch_max(now, Ordering::SeqCst);
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
    }

    fn vertex(key: usize) -> Value {
        json!({ "_id": format!("n/{key}"), "_key": key.to_string(), "ref": format!("n/{}", key + 1) })
    }
}

fn key_of(id: &str) -> usize {
    id.strip_prefix("n/").and_then(|k| k.parse().ok()).unwrap()
}

#[async_trait]
impl GraphBackend for ChainBackend {
    fn backend_name(&self) -> &str {
        "chain"
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.fetches
            .lock()
            .unwrap()
            .push(format!("{collection}/{key}"));
        self.visit().await;
        Ok((collection == "n").then(|| Self::vertex(key.parse().unwrap())))
    }
    async fn list_documents(
        &self,
        collection: &str,
        _limit: Option<usize>,
        _offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        assert_eq!(collection, "persons");
        Ok([0, 100, 200].into_iter().map(Self::vertex).collect())
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        assert_eq!(opts.edges[0].collection, "knows");
        self.traversals.lock().unwrap().push(start.to_string());
        self.visit().await;
        let from = key_of(start);
        Ok(vec![TraversalPath {
            vertices: vec![Self::vertex(from + 1).into()],
            edges: vec![json!({ "_from": start, "_to": format!("n/{}", from + 1) }).into()],
            depth: 1,
            score: 1.0,
        }])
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

async fn run(query: &str) -> Vec<Value> {
    parse_and_execute_backend(query, &ChainBackend::default(), &HashMap::new())
        .await
        .unwrap()
}

/// A chain of `levels` correlated traversals from each person.
fn traversal_chain(levels: usize) -> String {
    let mut query = String::from("FOR v0 IN persons ");
    for level in 1..=levels {
        query.push_str(&format!(
            "FOR v{level} IN 1..1 OUTBOUND v{}._id knows ",
            level - 1
        ));
    }
    query.push_str(&format!("RETURN v{levels}._id"));
    query
}

#[tokio::test]
async fn chained_correlated_traversals_resolve_at_every_depth() {
    for levels in [1, 3, 4, 5, 7] {
        let expected: Vec<Value> = [0, 100, 200]
            .into_iter()
            .map(|start| json!(format!("n/{}", start + levels)))
            .collect();
        assert_eq!(
            run(&traversal_chain(levels)).await,
            expected,
            "{levels} levels"
        );
    }
}

#[tokio::test]
async fn nested_document_calls_resolve_at_every_depth() {
    for levels in [1, 4, 5, 8] {
        let mut expr = String::from(r#""n/0""#);
        for _ in 0..levels {
            expr = format!("DOCUMENT({expr}).ref");
        }
        let rows = run(&format!("RETURN {expr}")).await;
        assert_eq!(rows, [json!(format!("n/{levels}"))], "{levels} levels");
    }
}

#[tokio::test]
async fn a_chain_mixing_traversals_and_documents_resolves() {
    let rows = run(
        "FOR p IN persons FOR a IN 1..1 OUTBOUND p._id knows LET b = DOCUMENT(a.ref) \
         FOR c IN 1..1 OUTBOUND b._id knows LET d = DOCUMENT(c.ref) \
         FOR e IN 1..1 OUTBOUND d._id knows RETURN DOCUMENT(e.ref)._id",
    )
    .await;
    assert_eq!(rows, [json!("n/6"), json!("n/106"), json!("n/206")]);
}

#[tokio::test]
async fn the_ids_a_round_discovers_are_fetched_together_once_each() {
    let backend = ChainBackend::default();
    let ids: Vec<String> = (0..40).map(|k| format!("n/{}", k % 20)).collect();
    let rows = parse_and_execute_backend(
        "FOR id IN @ids RETURN DOCUMENT(id)._id",
        &backend,
        &HashMap::from([("ids".to_string(), json!(ids))]),
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 40);
    assert_eq!(rows[25], json!("n/5"));
    // Each distinct id is fetched once, and more than one is in flight.
    assert_eq!(backend.fetches.lock().unwrap().len(), 20);
    let most = backend.most_in_flight.load(Ordering::SeqCst);
    assert!(most > 1, "fetched one at a time");
    assert!(most <= 8, "{most} lookups in flight");

    let backend = ChainBackend::default();
    parse_and_execute_backend(&traversal_chain(1), &backend, &HashMap::new())
        .await
        .unwrap();
    assert_eq!(backend.traversals.lock().unwrap().len(), 3);
    assert!(
        backend.most_in_flight.load(Ordering::SeqCst) > 1,
        "traversed one at a time"
    );
}
