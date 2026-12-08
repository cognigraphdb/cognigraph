//! Route backend work runs off the runtime workers: a health request is
//! answered while every worker's request waits on a slow store, and a
//! request past its timeout answers 408 instead of waiting for the store.
//!
//! The store double blocks its thread inside the read calls, as the Native
//! store does while it scans. Each test body runs on its own thread with two
//! runtime workers; the waits are thread sleeps on purpose, because a
//! runtime timer cannot fire while every worker is blocked.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_core::{
    CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend, IndexDef, QueryLanguage,
    Result, SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::state::AppState;

const WORKERS: usize = 2;
const STALL: Duration = Duration::from_millis(1_500);

struct SlowBackend {
    inner: NativeBackend,
}

fn stall() {
    std::thread::sleep(STALL);
}

#[async_trait::async_trait]
impl GraphBackend for SlowBackend {
    fn backend_name(&self) -> &str {
        "slow"
    }
    fn query_language(&self) -> QueryLanguage {
        self.inner.query_language()
    }
    fn supports_atomic_batches(&self) -> bool {
        self.inner.supports_atomic_batches()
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
        stall();
        self.inner.list_documents(c, limit, offset).await
    }
    async fn list_documents_filtered(
        &self,
        c: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.inner
            .list_documents_filtered(c, predicates, fields, limit, offset)
            .await
    }
    async fn export_snapshot(&self) -> Result<Value> {
        stall();
        self.inner.export_snapshot().await
    }
    async fn export_snapshot_chunks(&self) -> Result<cognigraph_core::snapshot::SnapshotChunks> {
        stall();
        self.inner.export_snapshot_chunks().await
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
    async fn get_edges(&self, c: &str, vertex: &str, direction: Direction) -> Result<Vec<Value>> {
        stall();
        self.inner.get_edges(c, vertex, direction).await
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        stall();
        self.inner.traverse(start, opts).await
    }
    async fn vector_search(
        &self,
        c: &str,
        vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        stall();
        self.inner.vector_search(c, vector, opts).await
    }
    async fn text_search(
        &self,
        c: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        stall();
        self.inner.text_search(c, query, fields, limit).await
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

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

async fn state() -> AppState {
    let inner = NativeBackend::new();
    for key in ["a", "b"] {
        inner
            .create_document("docs", json!({"_key": key, "content": "alpha beta"}))
            .await
            .unwrap();
    }
    inner
        .create_document(
            "embeddings",
            json!({"_key": "e", "document_id": "docs/a", "embedding": [1.0, 0.0]}),
        )
        .await
        .unwrap();
    inner
        .upsert_edge("document_relations", "docs/a", "docs/b", "LINKS", json!({}))
        .await
        .unwrap();
    AppState::new(SlowBackend { inner }).with_embedder(FixedEmbedder)
}

fn app(state: &AppState, timeout: Option<Duration>) -> Router {
    let app = Router::new()
        .nest("/health", crate::routes::health::router())
        .nest("/api/search", crate::routes::search::router())
        .nest("/api/graph", crate::routes::graph::router())
        .nest("/api/documents", crate::routes::documents::router())
        .nest("/api/admin", crate::routes::admin::router())
        .with_state(state.clone());
    match timeout {
        Some(timeout) => app.layer(tower_http::timeout::TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            timeout,
        )),
        None => app,
    }
}

async fn send(app: Router, request: Request<Body>) -> StatusCode {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let _ = to_bytes(response.into_body(), usize::MAX).await;
    status
}

fn post(uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn get(uri: &str) -> Request<Body> {
    Request::builder().uri(uri).body(Body::empty()).unwrap()
}

/// Snapshot export answers only an Admin caller.
fn as_admin(mut request: Request<Body>) -> Request<Body> {
    request.extensions_mut().insert(cognigraph_auth::User {
        key: "admin".into(),
        username: "admin".into(),
        role: cognigraph_auth::Role::Admin,
        tenant: "default".into(),
    });
    request
}

/// A route's name and a builder for one request to it.
type SlowRequest = (&'static str, fn() -> Request<Body>);

/// One request per route whose backend work used to run on the worker.
fn slow_requests() -> Vec<SlowRequest> {
    vec![
        ("vector search", || {
            post(
                "/api/search/vector",
                json!({"collection": "embeddings", "vector": [1.0, 0.0], "threshold": 0.0}),
            )
        }),
        ("text search", || {
            post(
                "/api/search/text",
                json!({"collection": "docs", "query": "alpha"}),
            )
        }),
        ("semantic search", || {
            post(
                "/api/search/semantic",
                json!({"collection": "embeddings", "query": "alpha", "threshold": 0.0}),
            )
        }),
        ("hybrid search", || {
            post(
                "/api/search/hybrid",
                json!({"documents_collection": "docs", "embeddings_collection": "embeddings",
                       "query": "alpha", "threshold": 0.0}),
            )
        }),
        ("graph-augmented search", || {
            post(
                "/api/search/graph-augmented",
                json!({"collection": "embeddings", "query": "alpha", "threshold": 0.0}),
            )
        }),
        ("traversal", || {
            post("/api/graph/traverse", json!({"start_vertex": "docs/a"}))
        }),
        ("edge listing", || {
            get("/api/graph/relationships?vertex_id=docs/a")
        }),
        ("document listing", || get("/api/documents?collection=docs")),
        ("snapshot export", || as_admin(get("/api/admin/export"))),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_answers_while_every_worker_has_a_slow_backend_request() {
    let state = state().await;
    let app = app(&state, None);
    for (route, request) in slow_requests() {
        let slow: Vec<_> = (0..WORKERS)
            .map(|_| tokio::spawn(send(app.clone(), request())))
            .collect();
        std::thread::sleep(Duration::from_millis(300));

        let asked = Instant::now();
        let status = tokio::spawn(send(app.clone(), get("/health")))
            .await
            .unwrap();
        let waited = asked.elapsed();
        assert_eq!(status, StatusCode::OK, "{route}");
        assert!(
            waited < Duration::from_millis(700),
            "{route}: health waited {waited:?} behind the store"
        );

        for request in slow {
            assert_eq!(request.await.unwrap(), StatusCode::OK, "{route}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_past_its_timeout_answers_408_without_waiting_for_the_store() {
    let state = state().await;
    let app = app(&state, Some(Duration::from_millis(300)));
    for (route, request) in slow_requests() {
        let asked = Instant::now();
        let status = tokio::spawn(send(app.clone(), request())).await.unwrap();
        let waited = asked.elapsed();
        assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{route}");
        assert!(
            waited < STALL,
            "{route}: the timeout waited {waited:?} for the store"
        );
    }
}
