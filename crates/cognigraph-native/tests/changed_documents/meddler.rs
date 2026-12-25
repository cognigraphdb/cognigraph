//! A store with another writer that acts at an exact moment: right before a
//! chosen write of the statement under test, after everything that write was
//! computed from has been read.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use cognigraph_core::{
    BatchOp, CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend, IndexDef, Result,
    SearchHit, SortOrder, SortedDocuments, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

pub enum Act {
    Write(Vec<BatchOp>),
    Import(Value),
    Recreate(&'static str, Vec<Value>),
    Wait(std::time::Duration),
    Query(&'static str),
}

pub struct Meddler {
    pub store: Arc<NativeBackend>,
    /// What to do before the statement's n-th write, counted from 0.
    acts: Mutex<HashMap<usize, Vec<Act>>>,
    /// Done before every write of the statement.
    always: Option<Vec<BatchOp>>,
    /// Done right after a document was inserted, before anybody hears of it.
    after_insert: Vec<BatchOp>,
    pub writes: AtomicUsize,
}

pub fn merge(collection: &str, key: &str, merge: Value) -> BatchOp {
    BatchOp::Update {
        collection: collection.into(),
        key: key.into(),
        merge,
    }
}

pub fn insert(collection: &str, doc: Value) -> BatchOp {
    BatchOp::Insert {
        collection: collection.into(),
        doc,
    }
}

pub fn delete(collection: &str, key: &str) -> BatchOp {
    BatchOp::Delete {
        collection: collection.into(),
        key: key.into(),
    }
}

impl Meddler {
    pub async fn new(collection: &str, docs: &[Value]) -> Self {
        Self::on(NativeBackend::new(), collection, docs).await
    }

    pub async fn on(store: NativeBackend, collection: &str, docs: &[Value]) -> Self {
        store
            .ensure_collection(collection, CollectionType::Document)
            .await
            .unwrap();
        store.bulk_insert(collection, docs.to_vec()).unwrap();
        Self {
            store: Arc::new(store),
            acts: Mutex::default(),
            always: None,
            after_insert: Vec::new(),
            writes: AtomicUsize::new(0),
        }
    }

    pub fn act(self, before: usize, act: Act) -> Self {
        self.acts
            .lock()
            .unwrap()
            .entry(before)
            .or_default()
            .push(act);
        self
    }

    pub fn before(self, write: usize, ops: Vec<BatchOp>) -> Self {
        self.act(write, Act::Write(ops))
    }

    pub fn always(mut self, ops: Vec<BatchOp>) -> Self {
        self.always = Some(ops);
        self
    }

    pub fn after_insert(mut self, ops: Vec<BatchOp>) -> Self {
        self.after_insert = ops;
        self
    }

    pub async fn unique(self, collection: &str, field: &str) -> Self {
        let index = IndexDef {
            name: Some(format!("{field}_unique")),
            fields: vec![field.into()],
            index_type: cognigraph_core::IndexType::Persistent,
            unique: true,
            sparse: false,
        };
        self.store.ensure_index(collection, &index).await.unwrap();
        self
    }

    /// The other writer is another task: nothing of the statement's own
    /// context may reach it.
    async fn meddle(&self) {
        let write = self.writes.fetch_add(1, Ordering::SeqCst);
        let acts = self.acts.lock().unwrap().remove(&write);
        let always = self.always.clone().map(Act::Write);
        for act in acts.into_iter().flatten().chain(always) {
            let store = self.store.clone();
            tokio::spawn(async move {
                match act {
                    Act::Write(ops) => {
                        store.execute_batch(ops).await.unwrap();
                    }
                    Act::Wait(time) => tokio::time::sleep(time).await,
                    Act::Query(query) => {
                        let mode = QueryMode::ReadWrite;
                        let budget = ExecutionBudget::default();
                        let binds = HashMap::new();
                        parse_and_execute_backend_with_options(
                            query, &*store, &binds, mode, budget,
                        )
                        .await
                        .unwrap();
                    }
                    Act::Import(snapshot) => store.import_snapshot(&snapshot).await.unwrap(),
                    Act::Recreate(name, docs) => {
                        store.drop_collection(name).await.unwrap();
                        store
                            .ensure_collection(name, CollectionType::Document)
                            .await
                            .unwrap();
                        store.bulk_insert(name, docs).unwrap();
                    }
                }
            })
            .await
            .unwrap();
        }
    }

    async fn inserted(&self) {
        let (store, ops) = (self.store.clone(), self.after_insert.clone());
        tokio::spawn(async move { store.execute_batch(ops).await.unwrap() })
            .await
            .unwrap();
    }

    pub async fn run(&self, query: &str) -> std::result::Result<Vec<Value>, ExecutionError> {
        self.run_within(query, &[], ExecutionBudget::default())
            .await
    }

    pub async fn run_within(
        &self,
        query: &str,
        binds: &[(&str, Value)],
        budget: ExecutionBudget,
    ) -> std::result::Result<Vec<Value>, ExecutionError> {
        let binds = binds
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect();
        parse_and_execute_backend_with_options(query, self, &binds, QueryMode::ReadWrite, budget)
            .await
    }

    /// A field of a stored document, read past the statement's answer.
    pub async fn stored(&self, collection: &str, key: &str, field: &str) -> Value {
        match self.store.get_document(collection, key).await.unwrap() {
            Some(doc) => doc.get(field).cloned().unwrap_or(Value::Null),
            None => json!("no document"),
        }
    }

    pub async fn keys(&self, collection: &str) -> Vec<String> {
        self.store
            .list_documents(collection, None, None)
            .await
            .unwrap()
            .iter()
            .map(|doc| doc["_key"].as_str().unwrap().to_string())
            .collect()
    }
}

#[async_trait]
impl GraphBackend for Meddler {
    fn backend_name(&self) -> &str {
        "native-with-another-writer"
    }
    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        self.meddle().await;
        let id = self.store.create_document(collection, doc).await?;
        self.inserted().await;
        Ok(id)
    }
    async fn insert_document(&self, collection: &str, doc: Value) -> Result<Value> {
        self.meddle().await;
        let stored = self.store.insert_document(collection, doc).await?;
        self.inserted().await;
        Ok(stored)
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.store.get_document(collection, key).await
    }
    async fn update_document(&self, collection: &str, key: &str, patch: Value) -> Result<Value> {
        self.meddle().await;
        self.store.update_document(collection, key, patch).await
    }
    async fn replace_document(&self, collection: &str, key: &str, doc: Value) -> Result<Value> {
        self.meddle().await;
        self.store.replace_document(collection, key, doc).await
    }
    async fn delete_document(&self, collection: &str, key: &str) -> Result<bool> {
        self.meddle().await;
        self.store.delete_document(collection, key).await
    }
    async fn watch_writes(&self, collection: &str) -> Result<cognigraph_core::WriteWatch> {
        self.store.watch_writes(collection).await
    }
    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.store.list_documents(collection, limit, offset).await
    }
    async fn list_documents_projected(
        &self,
        collection: &str,
        fields: &[String],
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.store
            .list_documents_projected(collection, fields, limit, offset)
            .await
    }
    async fn list_documents_filtered(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.store
            .list_documents_filtered(collection, predicates, fields, limit, offset)
            .await
    }
    async fn list_documents_sorted(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        sort: &SortOrder,
        fields: Option<&[String]>,
        limit: usize,
    ) -> Result<Option<SortedDocuments>> {
        self.store
            .list_documents_sorted(collection, predicates, sort, fields, limit)
            .await
    }
    async fn document_count(&self, collection: &str) -> Result<Option<usize>> {
        self.store.document_count(collection).await
    }
    async fn create_edge(&self, collection: &str, edge: Value) -> Result<DocumentId> {
        self.store.create_edge(collection, edge).await
    }
    async fn upsert_edge(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation: &str,
        props: Value,
    ) -> Result<Value> {
        self.store
            .upsert_edge(collection, from, to, relation, props)
            .await
    }
    async fn get_edges(&self, collection: &str, id: &str, dir: Direction) -> Result<Vec<Value>> {
        self.store.get_edges(collection, id, dir).await
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        self.store.traverse(start, opts).await
    }
    async fn vector_search(
        &self,
        collection: &str,
        vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.store.vector_search(collection, vector, opts).await
    }
    async fn text_search(
        &self,
        collection: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.store
            .text_search(collection, query, fields, limit)
            .await
    }
    async fn query(&self, query: &str, binds: HashMap<String, Value>) -> Result<Vec<Value>> {
        self.store.query(query, binds).await
    }
    async fn ensure_collection(&self, name: &str, kind: CollectionType) -> Result<()> {
        self.store.ensure_collection(name, kind).await
    }
    async fn ensure_index(&self, collection: &str, index: &IndexDef) -> Result<()> {
        self.store.ensure_index(collection, index).await
    }
    async fn drop_collection(&self, name: &str) -> Result<()> {
        self.store.drop_collection(name).await
    }
}
