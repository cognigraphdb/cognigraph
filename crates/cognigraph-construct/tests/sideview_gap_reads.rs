//! Side-view gap detection reads each entity's fact edges at most once per
//! run, however many candidates the entity appears in.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use cognigraph_construct::ingest::entity_key;
use cognigraph_construct::sideviews::gaps::{SideViewText, detect_sideview_gaps};
use cognigraph_construct::{EntityDef, RelationRule, SpaceType};
use cognigraph_core::{
    BatchOp, CollectionInfo, CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend,
    IndexDef, Result, SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

/// A native backend that records every `get_edges` vertex.
#[derive(Default)]
struct Counting {
    inner: NativeBackend,
    edge_reads: Mutex<Vec<String>>,
}

#[async_trait]
impl GraphBackend for Counting {
    fn backend_name(&self) -> &str {
        "counting-native"
    }
    async fn execute_batch(&self, ops: Vec<BatchOp>) -> Result<Vec<Value>> {
        self.inner.execute_batch(ops).await
    }
    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        self.inner.create_document(collection, doc).await
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.inner.get_document(collection, key).await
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
        self.inner.list_documents(collection, limit, offset).await
    }
    async fn list_documents_filtered(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.inner
            .list_documents_filtered(collection, predicates, fields, limit, offset)
            .await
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
        self.edge_reads.lock().unwrap().push(id.to_string());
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
    async fn list_collections(&self) -> Result<Vec<CollectionInfo>> {
        self.inner.list_collections().await
    }
}

fn entity(name: &str) -> EntityDef {
    EntityDef {
        name: name.into(),
        entity_type: "thing".into(),
        aliases: Vec::new(),
    }
}

fn rule(source: &str, relation: &str, target: &str) -> RelationRule {
    serde_json::from_value(json!({"source": source, "relation": relation, "target": target}))
        .unwrap()
}

fn space() -> SpaceType {
    SpaceType {
        id: "supply".into(),
        name: String::new(),
        version: 1,
        description: String::new(),
        entities: ["Meridian", "Xylo", "Yarrow", "Zinnia"]
            .into_iter()
            .map(entity)
            .collect(),
        relation_rules: vec![
            rule("Meridian", "SUPPLIES", "Xylo"),
            rule("Meridian", "SUPPLIES", "Yarrow"),
            rule("Meridian", "SUPPLIES", "Zinnia"),
        ],
    }
}

fn view(id: &str, text: &str) -> SideViewText {
    SideViewText {
        id: id.into(),
        question: "q".into(),
        answer: text.into(),
    }
}

async fn backend(edges: &[(&str, &str, &str)]) -> Counting {
    let backend = Counting::default();
    backend
        .inner
        .ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    for (index, (source, target, space_id)) in edges.iter().enumerate() {
        backend
            .inner
            .bulk_insert(
                "facts",
                vec![json!({
                    "_key": format!("f{index}"),
                    "_from": format!("entities/{}", entity_key(source)),
                    "_to": format!("entities/{}", entity_key(target)),
                    "relation_type": "SUPPLIES",
                    "space_id": space_id,
                })],
            )
            .unwrap();
    }
    backend
}

fn reads_per_vertex(backend: &Counting) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for vertex in backend.edge_reads.lock().unwrap().iter() {
        *counts.entry(vertex.clone()).or_insert(0) += 1;
    }
    counts
}

#[tokio::test]
async fn an_entity_in_several_candidates_has_its_edges_read_once() {
    // Meridian appears in three candidates; none is connected in s1.
    let backend = backend(&[("Xylo", "Zinnia", "s1")]).await;
    let views = [view("sv1", "Meridian supplies Xylo, Yarrow and Zinnia.")];
    let report = detect_sideview_gaps(&backend, &space(), "s1", &views, 1)
        .await
        .unwrap();
    assert_eq!(report.candidates.len(), 3, "{report:?}");
    let reads = reads_per_vertex(&backend);
    assert!(reads.values().all(|&count| count == 1), "{reads:?}");
    assert!(reads.len() <= 4, "{reads:?}");
}

#[tokio::test]
async fn a_cached_read_still_answers_both_directions_and_the_space() {
    // Meridian -> Xylo in s1 connects that pair; Yarrow -> Meridian in s1
    // connects the reverse pair; Meridian -> Zinnia exists only in s2.
    let backend = backend(&[
        ("Meridian", "Xylo", "s1"),
        ("Yarrow", "Meridian", "s1"),
        ("Meridian", "Zinnia", "s2"),
    ])
    .await;
    let views = [view("sv1", "Meridian supplies Xylo, Yarrow and Zinnia.")];
    let report = detect_sideview_gaps(&backend, &space(), "s1", &views, 1)
        .await
        .unwrap();
    let candidates: Vec<&str> = report
        .candidates
        .iter()
        .map(|c| c.fact.target.as_str())
        .collect();
    assert_eq!(candidates, ["Zinnia"]);
    let connected: Vec<&str> = report
        .skipped
        .iter()
        .filter(|skip| skip.reason == "endpoints_connected")
        .map(|skip| skip.target.as_str())
        .collect();
    assert_eq!(connected, ["Xylo", "Yarrow"]);
    assert!(reads_per_vertex(&backend).values().all(|&count| count == 1));
}
