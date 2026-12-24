//! What a CGQL mutation reads from the backend: no `OLD` or `NEW` read that
//! `RETURN` does not use, an `UPSERT` without `_key` that reads only the
//! documents its search fields match (and charges them as source rows), and
//! an empty search object refused before any read or write.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use cognigraph_core::{
    CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

/// A native backend that records every document read: `get` per call, and
/// for list calls the number of documents returned.
struct Counting {
    inner: NativeBackend,
    reads: Mutex<Vec<(&'static str, usize)>>,
}

impl Counting {
    fn new() -> Self {
        Self {
            inner: NativeBackend::new(),
            reads: Mutex::new(Vec::new()),
        }
    }

    fn note(&self, kind: &'static str, rows: usize) {
        self.reads.lock().unwrap().push((kind, rows));
    }

    fn take(&self) -> Vec<(&'static str, usize)> {
        std::mem::take(&mut *self.reads.lock().unwrap())
    }
}

#[async_trait]
impl GraphBackend for Counting {
    fn backend_name(&self) -> &str {
        "counting-native"
    }
    async fn watch_writes(&self, collection: &str) -> Result<cognigraph_core::WriteWatch> {
        self.inner.watch_writes(collection).await
    }
    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        self.inner.create_document(collection, doc).await
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        self.note("get", 1);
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
        let rows = self.inner.list_documents(collection, limit, offset).await?;
        self.note("list", rows.len());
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
        self.note("filtered", rows.len());
        Ok(rows)
    }
    async fn equality_index(
        &self,
        collection: &str,
        path: &[String],
        value: Option<&Value>,
    ) -> Result<Option<String>> {
        self.inner.equality_index(collection, path, value).await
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

async fn seeded(docs: &[Value]) -> Counting {
    let backend = Counting::new();
    for doc in docs {
        backend
            .inner
            .create_document("notes", doc.clone())
            .await
            .unwrap();
    }
    backend
}

async fn run(
    backend: &Counting,
    query: &str,
    binds: &[(&str, Value)],
    budget: ExecutionBudget,
) -> std::result::Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        &binds
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
        QueryMode::ReadWrite,
        budget,
    )
    .await
}

fn abc() -> Vec<Value> {
    vec![
        json!({"_key": "a", "v": 1}),
        json!({"_key": "b", "v": 2}),
        json!({"_key": "c", "v": 3}),
    ]
}

#[tokio::test]
async fn a_mutation_without_return_reads_nothing_back() {
    for query in [
        r#"INSERT {_key: "x", v: 9} INTO notes"#,
        r#"UPDATE "a" WITH {v: 10} IN notes"#,
        r#"REPLACE "b" WITH {v: 11} IN notes"#,
        r#"REMOVE "c" IN notes"#,
        r#"FOR k IN ["a", "b"] UPDATE k WITH {w: 1} IN notes"#,
    ] {
        let backend = seeded(&abc()).await;
        run(&backend, query, &[], ExecutionBudget::unlimited())
            .await
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        assert_eq!(backend.take(), vec![], "{query}");
    }
    // UPSERT reads only to find its match.
    for (query, matched) in [
        (
            r#"UPSERT {_key: "a"} INSERT {_key: "a"} UPDATE {seen: true} IN notes"#,
            true,
        ),
        (
            r#"UPSERT {_key: "y"} INSERT {_key: "y"} UPDATE {seen: true} IN notes"#,
            false,
        ),
    ] {
        let backend = seeded(&abc()).await;
        run(&backend, query, &[], ExecutionBudget::unlimited())
            .await
            .unwrap();
        assert_eq!(backend.take(), vec![("get", 1)], "{query}");
        let key = if matched { "a" } else { "y" };
        assert!(
            backend
                .inner
                .get_document("notes", key)
                .await
                .unwrap()
                .is_some()
        );
    }
}

#[tokio::test]
async fn return_reads_only_what_it_uses_and_answers_as_before() {
    for (query, reads, answer) in [
        (
            r#"INSERT {_key: "x", v: 9} INTO notes RETURN NEW.v"#,
            vec![("get", 1)],
            json!([9]),
        ),
        (
            r#"INSERT {_key: "x", v: 9} INTO notes RETURN OLD"#,
            vec![],
            json!([null]),
        ),
        (
            r#"INSERT {_key: "x", v: 9} INTO notes RETURN 1"#,
            vec![],
            json!([1]),
        ),
        (
            r#"UPDATE "a" WITH {v: 10} IN notes RETURN [OLD.v, NEW.v]"#,
            vec![("get", 1)],
            json!([[1, 10]]),
        ),
        (
            r#"UPDATE "a" WITH {v: 10} IN notes RETURN NEW.v"#,
            vec![],
            json!([10]),
        ),
        (
            r#"REPLACE "b" WITH {v: 11} IN notes RETURN OLD.v"#,
            vec![("get", 1)],
            json!([2]),
        ),
        (
            r#"REMOVE "c" IN notes RETURN OLD.v"#,
            vec![("get", 1)],
            json!([3]),
        ),
        (r#"REMOVE "c" IN notes RETURN NEW"#, vec![], json!([null])),
        (
            r#"REMOVE "c" IN notes RETURN (true ? OLD.v : 0)"#,
            vec![("get", 1)],
            json!([3]),
        ),
        (
            r#"REMOVE "c" IN notes RETURN FIRST([OLD]).v"#,
            vec![("get", 1)],
            json!([3]),
        ),
        (
            r#"UPSERT {_key: "y"} INSERT {_key: "y", v: 5} UPDATE {} IN notes RETURN NEW.v"#,
            vec![("get", 1), ("get", 1)],
            json!([5]),
        ),
        (
            r#"UPSERT {_key: "a"} INSERT {} UPDATE {v: 7} IN notes RETURN [OLD.v, NEW.v]"#,
            vec![("get", 1)],
            json!([[1, 7]]),
        ),
    ] {
        let backend = seeded(&abc()).await;
        let rows = run(&backend, query, &[], ExecutionBudget::unlimited())
            .await
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        let numbers = |v: &Value| serde_json::to_string(v).unwrap().replace(".0", "");
        assert_eq!(numbers(&Value::Array(rows)), numbers(&answer), "{query}");
        assert_eq!(backend.take(), reads, "{query}");
    }
}

fn users(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| json!({"_key": format!("u{i:04}"), "email": format!("e{i}@example.test")}))
        .collect()
}

#[tokio::test]
async fn an_upsert_without_key_reads_only_the_documents_it_matches() {
    // Emails 490..500 are held twice; the search reads and updates only the
    // first holder in key order.
    let mut docs = users(500);
    docs.extend(
        (490..500)
            .map(|i| json!({"_key": format!("v{i:04}"), "email": format!("e{i}@example.test")})),
    );
    let backend = seeded(&docs).await;
    let rows: Vec<Value> = (490..510)
        .map(|i| json!({"email": format!("e{i}@example.test"), "n": i}))
        .collect();
    run(
        &backend,
        "FOR r IN @rows UPSERT {email: r.email} INSERT r UPDATE {seen: true} IN notes",
        &[("rows", Value::Array(rows))],
        ExecutionBudget::unlimited(),
    )
    .await
    .unwrap();
    let reads = backend.take();
    assert!(
        reads.iter().all(|(kind, _)| *kind == "filtered"),
        "{reads:?}"
    );
    assert_eq!(reads.iter().map(|(_, n)| n).sum::<usize>(), 10, "{reads:?}");
    let all = backend
        .inner
        .list_documents("notes", None, None)
        .await
        .unwrap();
    assert_eq!(all.len(), 520);
    let seen: Vec<&str> = all
        .iter()
        .filter(|d| d["seen"] == json!(true))
        .map(|d| d["_key"].as_str().unwrap())
        .collect();
    assert_eq!(
        seen,
        (490..500).map(|i| format!("u{i:04}")).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn an_upsert_on_null_matches_an_explicit_null_not_a_missing_field() {
    // `a` lacks the field and comes first in key order; only `b` holds null.
    let backend = seeded(&[
        json!({"_key": "a", "v": 1}),
        json!({"_key": "b", "v": 2, "z": null}),
    ])
    .await;
    let rows = run(
        &backend,
        "UPSERT {z: null} INSERT {_key: \"c\"} UPDATE {hit: true} IN notes RETURN NEW._key",
        &[],
        ExecutionBudget::unlimited(),
    )
    .await
    .unwrap();
    assert_eq!(rows, vec![json!("b")]);
}

#[tokio::test]
async fn upsert_searches_count_as_source_rows() {
    // Users 0..50 exist; rows 40..60 match ten of them and miss ten. Each of
    // the 20 searches counts one row, found or not, on top of the 20 bound
    // rows: 40 in all.
    let rows: Vec<Value> = (40..60)
        .map(|i| json!({"email": format!("e{i}@example.test"), "_key": format!("u{i:04}")}))
        .collect();
    for search in ["{email: r.email}", "{_key: r._key}"] {
        let query =
            format!("FOR r IN @rows UPSERT {search} INSERT r UPDATE {{seen: true}} IN notes");
        let cap = |max| ExecutionBudget {
            max_source_rows: Some(max),
            ..ExecutionBudget::unlimited()
        };
        let backend = seeded(&users(50)).await;
        let err = run(
            &backend,
            &query,
            &[("rows", Value::Array(rows.clone()))],
            cap(39),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ExecutionError::RowBudgetExceeded(39)),
            "{search}: {err}"
        );
        let backend = seeded(&users(50)).await;
        run(
            &backend,
            &query,
            &[("rows", Value::Array(rows.clone()))],
            cap(40),
        )
        .await
        .unwrap_or_else(|e| panic!("{search}: {e}"));
    }
}

#[tokio::test]
async fn an_empty_search_object_is_refused_before_any_read_or_write() {
    for (query, binds) in [
        (
            r#"UPSERT {} INSERT {_key: "z"} UPDATE {hit: true} IN notes"#,
            vec![],
        ),
        (
            r#"UPSERT @s INSERT {_key: "z"} UPDATE {hit: true} IN notes"#,
            vec![("s", json!({}))],
        ),
    ] {
        let backend = seeded(&abc()).await;
        let before = backend
            .inner
            .list_documents("notes", None, None)
            .await
            .unwrap();
        let err = run(&backend, query, &binds, ExecutionBudget::unlimited())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("at least one field"),
            "{query}: {err}"
        );
        assert_eq!(backend.take(), vec![], "{query}");
        assert_eq!(
            backend
                .inner
                .list_documents("notes", None, None)
                .await
                .unwrap(),
            before
        );
    }
}
