//! Rank boosts read only accepted rank-hint neurons from the managed
//! `neurons` collection: the rows a graph-augmented search reads to rank its
//! trace are bounded by the accepted hints, not by the size of any
//! collection, and a request cannot point the read at another collection.
//! A counting store double records the rows each list call hands back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cognigraph_core::{
    CollectionType, DocumentId, FieldPredicate, GraphBackend, IndexDef, QueryLanguage, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::tests::{FixedEmbedder, seeded_backend};
use super::*;

struct CountingBackend {
    inner: NativeBackend,
    rows: Mutex<HashMap<String, usize>>,
}

impl CountingBackend {
    fn count(&self, collection: &str, rows: &Result<Vec<Value>>) {
        if let Ok(rows) = rows {
            *self
                .rows
                .lock()
                .unwrap()
                .entry(collection.to_string())
                .or_default() += rows.len();
        }
    }
}

#[async_trait::async_trait]
impl GraphBackend for CountingBackend {
    fn backend_name(&self) -> &str {
        "counting"
    }
    fn query_language(&self) -> QueryLanguage {
        self.inner.query_language()
    }
    async fn create_document(&self, c: &str, doc: Value) -> Result<DocumentId> {
        self.inner.create_document(c, doc).await
    }
    async fn get_document(&self, c: &str, key: &str) -> Result<Option<Value>> {
        self.inner.get_document(c, key).await
    }
    async fn update_document(&self, c: &str, key: &str, merge: Value) -> Result<Value> {
        self.inner.update_document(c, key, merge).await
    }
    async fn replace_document(&self, c: &str, key: &str, doc: Value) -> Result<Value> {
        self.inner.replace_document(c, key, doc).await
    }
    async fn delete_document(&self, c: &str, key: &str) -> Result<bool> {
        self.inner.delete_document(c, key).await
    }
    async fn list_documents(
        &self,
        c: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows = self.inner.list_documents(c, limit, offset).await;
        self.count(c, &rows);
        rows
    }
    async fn list_documents_projected(
        &self,
        c: &str,
        fields: &[String],
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows = self
            .inner
            .list_documents_projected(c, fields, limit, offset)
            .await;
        self.count(c, &rows);
        rows
    }
    async fn list_documents_filtered(
        &self,
        c: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows = self
            .inner
            .list_documents_filtered(c, predicates, fields, limit, offset)
            .await;
        self.count(c, &rows);
        rows
    }
    async fn create_edge(&self, c: &str, edge: Value) -> Result<DocumentId> {
        self.inner.create_edge(c, edge).await
    }
    async fn upsert_edge(
        &self,
        c: &str,
        from: &str,
        to: &str,
        relation: &str,
        data: Value,
    ) -> Result<Value> {
        self.inner.upsert_edge(c, from, to, relation, data).await
    }
    async fn get_edges(
        &self,
        c: &str,
        vertex: &str,
        direction: cognigraph_core::Direction,
    ) -> Result<Vec<Value>> {
        self.inner.get_edges(c, vertex, direction).await
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        self.inner.traverse(start, opts).await
    }
    async fn vector_search(
        &self,
        c: &str,
        vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.inner.vector_search(c, vector, opts).await
    }
    async fn query(&self, query: &str, binds: HashMap<String, Value>) -> Result<Vec<Value>> {
        self.inner.query(query, binds).await
    }
    async fn ensure_collection(&self, c: &str, kind: CollectionType) -> Result<()> {
        self.inner.ensure_collection(c, kind).await
    }
    async fn ensure_index(&self, c: &str, index: &IndexDef) -> Result<()> {
        self.inner.ensure_index(c, index).await
    }
    async fn drop_collection(&self, c: &str) -> Result<()> {
        self.inner.drop_collection(c).await
    }
}

const BULK: usize = 2_000;

/// The seeded graph plus one accepted MENTIONS rank hint among many other
/// neurons, and a large collection of non-neuron documents.
/// The seeded store with many neurons, of which one accepted rank hint.
/// With `facts`, the seed's SUPPLIES and MENTIONS edges are also in the
/// `facts` collection, the one accepted hints reweight.
async fn counting_state_with(facts: bool) -> (AppState, Arc<CountingBackend>) {
    let inner = seeded_backend().await;
    if facts {
        for (to, relation) in [("entities/b", "SUPPLIES"), ("entities/c", "MENTIONS")] {
            inner
                .upsert_edge("facts", "entities/a", to, relation, json!({}))
                .await
                .unwrap();
        }
    }
    for index in 0..BULK {
        inner
            .create_document("bulk", json!({"_key": format!("b{index}"), "text": "x"}))
            .await
            .unwrap();
    }
    let neuron = |key: &str, kind: &str, status: &str, relation: &str| {
        json!({
            "_key": key, "id": key, "type": kind, "status": status,
            "confidence": 0.9, "evidence": ["trace review"],
            "relation": relation, "boost": 200.0,
        })
    };
    inner
        .create_document(
            "neurons",
            neuron(
                "boost-mentions",
                "relation_rank_hint",
                "accepted",
                "MENTIONS",
            ),
        )
        .await
        .unwrap();
    for index in 0..200 {
        for (kind, status) in [
            ("relation_rank_hint", "proposed"),
            ("relation_rank_hint", "rejected"),
            ("alias", "accepted"),
        ] {
            let key = format!("{kind}-{status}-{index}");
            inner
                .create_document("neurons", neuron(&key, kind, status, "SUPPLIES"))
                .await
                .unwrap();
        }
    }
    let backend = Arc::new(CountingBackend {
        inner,
        rows: Mutex::new(HashMap::new()),
    });
    let state = AppState::new_shared(backend.clone()).with_embedder(FixedEmbedder);
    (state, backend)
}

async fn counting_state() -> (AppState, Arc<CountingBackend>) {
    counting_state_with(false).await
}

async fn search(state: &AppState, overrides: Value) -> std::result::Result<Value, AppError> {
    let mut wire =
        json!({"query": "who supplies what", "collection": "embeddings", "threshold": 0.0});
    wire.as_object_mut()
        .unwrap()
        .extend(overrides.as_object().unwrap().clone());
    graph_augmented_search(
        State(state.clone()),
        Json(serde_json::from_value(wire).unwrap()),
    )
    .await
    .map(|response| response.0)
}

fn rows_read(backend: &CountingBackend, collection: &str) -> usize {
    backend
        .rows
        .lock()
        .unwrap()
        .get(collection)
        .copied()
        .unwrap_or(0)
}

#[tokio::test]
async fn boosts_read_only_the_accepted_rank_hints() {
    let (state, backend) = counting_state_with(true).await;
    let response = search(&state, json!({"edge_collection": "facts"}))
        .await
        .unwrap();
    // The accepted hint still reweights the trace: MENTIONS outranks SUPPLIES.
    assert_eq!(
        response["graph_facts"][0]["relation"], "MENTIONS",
        "{response}"
    );
    assert_eq!(rows_read(&backend, "neurons"), 1, "{response}");
    assert_eq!(rows_read(&backend, "bulk"), 0);
}

#[tokio::test]
async fn a_request_cannot_name_another_collection_for_the_boost_read() {
    let (state, backend) = counting_state_with(true).await;
    for collection in ["bulk", "facts", "Neurons", ""] {
        let error = search(&state, json!({"neurons_collection": collection}))
            .await
            .unwrap_err();
        assert!(
            matches!(&error.0, cognigraph_core::CogniGraphError::ValidationError(message)
                if message.contains("neurons_collection")),
            "{collection}: {error:?}"
        );
    }
    assert_eq!(rows_read(&backend, "bulk"), 0);
    // The one collection neurons live in is still accepted by name.
    let response = search(
        &state,
        json!({"neurons_collection": "neurons", "edge_collection": "facts"}),
    )
    .await
    .unwrap();
    assert_eq!(response["graph_facts"][0]["relation"], "MENTIONS");
}

#[tokio::test]
async fn no_fact_edges_on_the_facts_collection_read_no_neurons() {
    let (state, backend) = counting_state().await;
    let response = search(&state, json!({"edge_collection": "facts"}))
        .await
        .unwrap();
    assert_eq!(response["graph_facts"], json!([]), "{response}");
    assert!(response.get("warnings").is_none(), "{response}");
    assert_eq!(rows_read(&backend, "neurons"), 0);
}
