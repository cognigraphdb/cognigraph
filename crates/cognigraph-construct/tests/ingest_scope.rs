//! What one ingest call reads and waits for: only the mention, fact and
//! semantics rows of its own chunks (selected through an index, never by
//! listing a collection), and never another space's ingest.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use cognigraph_construct::ingest::{FACT_SEMANTICS_COLLECTION, ingest_chunks_grounded_by};
use cognigraph_construct::{Chunk, EntityDef, RelationRule, SpaceType, ingest_chunks};
use cognigraph_core::{
    BatchOp, CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::Value;

const ROW_COLLECTIONS: [&str; 3] = ["mentions", "facts", FACT_SEMANTICS_COLLECTION];

fn space() -> SpaceType {
    SpaceType {
        id: "test".into(),
        name: "test".into(),
        version: 1,
        description: String::new(),
        entities: ["Alpha", "Beta", "Gamma"]
            .into_iter()
            .map(|name| EntityDef {
                name: name.into(),
                entity_type: "test".into(),
                aliases: Vec::new(),
            })
            .collect(),
        relation_rules: vec![RelationRule {
            source: "Alpha".into(),
            relation: "LINKS".into(),
            target: "Beta".into(),
            when_any: vec!["links beta".into()],
            require_in_sentence: Vec::new(),
            trigger_provenance: Default::default(),
        }],
    }
}

fn chunk(id: &str, text: &str) -> Chunk {
    Chunk {
        id: id.into(),
        title: id.into(),
        text: text.into(),
    }
}

/// One recorded read: how, which collection, and each returned row's space.
type Read = (&'static str, String, Vec<Option<String>>);

/// Reports that a batch started, then waits for a release.
type BatchGate = (
    tokio::sync::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

/// A native backend that records, per call, which collection was read, how,
/// and the `space_id` of every row it returned; and every entity point read.
#[derive(Default)]
struct Counting {
    inner: NativeBackend,
    reads: Mutex<Vec<Read>>,
    /// When set, the next batch reports that it started, then waits up to a
    /// second for a release before committing.
    batch_gate: Mutex<Option<BatchGate>>,
}

impl Counting {
    fn note(&self, kind: &'static str, collection: &str, rows: &[Value]) {
        let spaces = rows
            .iter()
            .map(|row| {
                row.get("space_id")
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .collect();
        self.reads
            .lock()
            .unwrap()
            .push((kind, collection.to_string(), spaces));
    }

    fn take(&self) -> Vec<Read> {
        std::mem::take(&mut *self.reads.lock().unwrap())
    }
}

#[async_trait]
impl GraphBackend for Counting {
    fn backend_name(&self) -> &str {
        "counting-native"
    }
    fn supports_atomic_batches(&self) -> bool {
        self.inner.supports_atomic_batches()
    }
    async fn execute_batch(&self, ops: Vec<BatchOp>) -> Result<Vec<Value>> {
        let gate = self.batch_gate.lock().unwrap().take();
        if let Some((started, release)) = gate {
            let _ = started.send(());
            let _ = release.recv_timeout(Duration::from_secs(1));
        }
        self.inner.execute_batch(ops).await
    }
    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        self.inner.create_document(collection, doc).await
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        let row = self.inner.get_document(collection, key).await?;
        self.note("get", collection, row.as_slice());
        Ok(row)
    }
    async fn update_document(&self, collection: &str, key: &str, patch: Value) -> Result<Value> {
        self.inner.update_document(collection, key, patch).await
    }
    async fn replace_document(&self, collection: &str, key: &str, doc: Value) -> Result<Value> {
        self.inner.replace_document(collection, key, doc).await
    }
    async fn delete_document(&self, collection: &str, key: &str) -> Result<bool> {
        self.inner.delete_document(collection, key).await
    }
    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows = self.inner.list_documents(collection, limit, offset).await?;
        self.note("list", collection, &rows);
        Ok(rows)
    }
    async fn list_documents_filtered(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows = self
            .inner
            .list_documents_filtered(collection, predicates, fields, limit, offset)
            .await?;
        self.note("filtered", collection, &rows);
        Ok(rows)
    }
    async fn create_edge(&self, collection: &str, edge: Value) -> Result<DocumentId> {
        self.inner.create_edge(collection, edge).await
    }
    async fn upsert_edge(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation: &str,
        props: Value,
    ) -> Result<Value> {
        self.inner
            .upsert_edge(collection, from, to, relation, props)
            .await
    }
    async fn get_edges(&self, collection: &str, id: &str, dir: Direction) -> Result<Vec<Value>> {
        self.inner.get_edges(collection, id, dir).await
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        self.inner.traverse(start, opts).await
    }
    async fn vector_search(
        &self,
        collection: &str,
        vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.inner.vector_search(collection, vector, opts).await
    }
    async fn query(&self, query: &str, binds: HashMap<String, Value>) -> Result<Vec<Value>> {
        self.inner.query(query, binds).await
    }
    async fn ensure_collection(&self, name: &str, kind: CollectionType) -> Result<()> {
        self.inner.ensure_collection(name, kind).await
    }
    async fn ensure_index(&self, collection: &str, index: &IndexDef) -> Result<()> {
        self.inner.ensure_index(collection, index).await
    }
    async fn drop_collection(&self, name: &str) -> Result<()> {
        self.inner.drop_collection(name).await
    }
}

#[tokio::test]
async fn ingest_reads_only_its_own_chunks_rows() {
    let backend = Counting::default();
    let config = space();
    // Another space with rows in every collection, and a second chunk of the
    // same space that this call does not touch.
    let other: Vec<Chunk> = (0..20)
        .map(|i| chunk(&format!("c{i}"), "Alpha links Beta. Gamma too."))
        .collect();
    ingest_chunks(&backend, "space-b", &config, &other, &[])
        .await
        .unwrap();
    ingest_chunks(
        &backend,
        "space-a",
        &config,
        &[chunk("untouched", "Alpha links Beta.")],
        &[],
    )
    .await
    .unwrap();
    backend.take();

    // Same chunk id as one of space-b's: the space still separates them.
    ingest_chunks(
        &backend,
        "space-a",
        &config,
        &[chunk("c3", "Alpha links Beta.")],
        &[],
    )
    .await
    .unwrap();
    let reads = backend.take();
    for (kind, collection, spaces) in &reads {
        if !ROW_COLLECTIONS.contains(&collection.as_str()) {
            continue;
        }
        assert_ne!(*kind, "list", "{collection} was listed whole");
        assert!(
            spaces.iter().all(|s| s.as_deref() == Some("space-a")),
            "{kind} on {collection} returned another space's rows: {spaces:?}"
        );
    }

    // Revising it replaces exactly its rows, and leaves every other row.
    ingest_chunks(
        &backend,
        "space-a",
        &config,
        &[chunk("c3", "Gamma only.")],
        &[],
    )
    .await
    .unwrap();
    let facts = backend
        .inner
        .list_documents("facts", None, None)
        .await
        .unwrap();
    let in_space = |space: &str, chunk: &str| {
        facts
            .iter()
            .filter(|f| f["space_id"] == space && f["evidence_chunk_id"] == chunk)
            .count()
    };
    assert_eq!(in_space("space-a", "c3"), 0);
    assert_eq!(in_space("space-a", "untouched"), 1);
    assert_eq!(in_space("space-b", "c3"), 1);
    let mentions = backend
        .inner
        .list_documents("mentions", None, None)
        .await
        .unwrap();
    let a_c3: Vec<&Value> = mentions
        .iter()
        .filter(|m| m["space_id"] == "space-a" && m["evidence_chunk_id"] == "c3")
        .collect();
    assert_eq!(a_c3.len(), 1, "only Gamma is mentioned now");
    assert_eq!(a_c3[0]["_to"], "entities/gamma");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ingest_does_not_wait_for_another_spaces_ingest() {
    let backend = Arc::new(NativeBackend::new());
    let config = Arc::new(space());
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    let (entered, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let entered = Arc::new(Mutex::new(Some(entered)));

    // Space A's grounding holds until space B's ingest is done.
    let slow = {
        let backend = backend.clone();
        let config = config.clone();
        tokio::spawn(async move {
            let grounder = move |_: &Chunk| {
                if let Some(entered) = entered.lock().unwrap().take() {
                    let _ = entered.send(());
                }
                let _ = released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(20));
                Vec::new()
            };
            ingest_chunks_grounded_by(
                backend.as_ref(),
                "space-a",
                config.as_ref(),
                &[chunk("c1", "Alpha links Beta.")],
                &grounder,
            )
            .await
        })
    };
    entered_rx.await.unwrap();

    let other = tokio::time::timeout(
        Duration::from_secs(5),
        ingest_chunks(
            backend.as_ref(),
            "space-b",
            config.as_ref(),
            &[chunk("c1", "Alpha links Beta.")],
            &[],
        ),
    )
    .await;
    release.send(()).unwrap();
    slow.await.unwrap().unwrap();
    assert!(
        other.expect("space-b waited for space-a's ingest").unwrap() == 1,
        "space-b grounded its fact"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_spaces_inserting_the_same_new_entity_both_succeed() {
    let backend = Arc::new(Counting::default());
    let config = Arc::new(space());
    let (started, started_rx) = tokio::sync::oneshot::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    *backend.batch_gate.lock().unwrap() = Some((started, release_rx));

    // Space A has decided to insert the new entities and is committing.
    let first = {
        let backend = backend.clone();
        let config = config.clone();
        tokio::spawn(async move {
            ingest_chunks(
                backend.as_ref(),
                "space-a",
                config.as_ref(),
                &[chunk("c1", "Alpha links Beta.")],
                &[],
            )
            .await
        })
    };
    started_rx.await.unwrap();
    // Space B needs the same entities. It must not decide on them before A's
    // commit is visible, or one of the two batches inserts a duplicate.
    let second = tokio::spawn({
        let backend = backend.clone();
        let config = config.clone();
        async move {
            ingest_chunks(
                backend.as_ref(),
                "space-b",
                config.as_ref(),
                &[chunk("c1", "Alpha links Beta.")],
                &[],
            )
            .await
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = release.send(());
    first.await.unwrap().expect("space-a ingest");
    second.await.unwrap().expect("space-b ingest");
    let entities = backend
        .inner
        .list_documents("entities", None, None)
        .await
        .unwrap();
    assert_eq!(entities.len(), 3, "Alpha, Beta and Gamma, once each");
}
