//! A store in which something happens right after a call that a script has
//! made, before the script gets the answer.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use cognigraph_core::{
    BatchOp, CollectionInfo, CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts, WriteWatch,
};
use cognigraph_native::NativeBackend;
use serde_json::Value;
use tokio::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Call {
    /// The paths from a vertex were read.
    Traverse,
    /// Every edge of a vertex was read.
    Edges,
    /// A batch was committed.
    Batch,
    /// A single document was created.
    Create,
    /// The collections were listed.
    Collections,
}

#[async_trait]
pub trait Then: Send {
    async fn after(&mut self, call: Call, store: &NativeBackend);
}

pub struct Hooked<T> {
    store: NativeBackend,
    then: Mutex<T>,
}

impl<T: Then + 'static> Hooked<T> {
    pub fn new(store: NativeBackend, then: T) -> Arc<Self> {
        let then = Mutex::new(then);
        Arc::new(Self { store, then })
    }

    async fn after<A>(&self, call: Call, answer: Result<A>) -> Result<A> {
        self.then.lock().await.after(call, &self.store).await;
        answer
    }
}

#[async_trait]
impl<T: Then + 'static> GraphBackend for Hooked<T> {
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        let paths = self.store.traverse(start, opts).await;
        self.after(Call::Traverse, paths).await
    }

    async fn get_edges(&self, name: &str, vertex: &str, way: Direction) -> Result<Vec<Value>> {
        let edges = self.store.get_edges(name, vertex, way).await;
        self.after(Call::Edges, edges).await
    }

    async fn execute_batch(&self, ops: Vec<BatchOp>) -> Result<Vec<Value>> {
        let written = self.store.execute_batch(ops).await;
        self.after(Call::Batch, written).await
    }

    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        let created = self.store.create_document(collection, doc).await;
        self.after(Call::Create, created).await
    }

    fn backend_name(&self) -> &str {
        self.store.backend_name()
    }

    async fn watch_writes(&self, collection: &str) -> Result<WriteWatch> {
        self.store.watch_writes(collection).await
    }

    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.store.get_document(collection, key).await
    }

    async fn list_collections(&self) -> Result<Vec<CollectionInfo>> {
        let known = self.store.list_collections().await;
        self.after(Call::Collections, known).await
    }

    async fn edge_keys(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation_type: &str,
    ) -> Result<Vec<String>> {
        self.store
            .edge_keys(collection, from, to, relation_type)
            .await
    }

    // The scripts under test do nothing else.

    async fn list_documents(
        &self,
        _: &str,
        _: Option<usize>,
        _: Option<usize>,
    ) -> Result<Vec<Value>> {
        unreachable!()
    }

    async fn vector_search(
        &self,
        _: &str,
        _: &[f64],
        _: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        unreachable!()
    }

    async fn query(&self, _: &str, _: HashMap<String, Value>) -> Result<Vec<Value>> {
        unreachable!()
    }

    async fn update_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        unreachable!()
    }

    async fn replace_document(&self, _: &str, _: &str, _: Value) -> Result<Value> {
        unreachable!()
    }

    async fn delete_document(&self, _: &str, _: &str) -> Result<bool> {
        unreachable!()
    }

    async fn create_edge(&self, _: &str, _: Value) -> Result<DocumentId> {
        unreachable!()
    }

    async fn upsert_edge(&self, _: &str, _: &str, _: &str, _: &str, _: Value) -> Result<Value> {
        unreachable!()
    }

    async fn ensure_collection(&self, _: &str, _: CollectionType) -> Result<()> {
        unreachable!()
    }

    async fn ensure_index(&self, _: &str, _: &IndexDef) -> Result<()> {
        unreachable!()
    }

    async fn drop_collection(&self, _: &str) -> Result<()> {
        unreachable!()
    }
}
