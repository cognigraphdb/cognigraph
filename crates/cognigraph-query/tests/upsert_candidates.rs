//! An `UPSERT` whose search has a `null` field reads candidates by the other
//! fields alone (a `null` matches only a field that is present and null, so
//! it cannot be pushed to the backend). That read asks for no more rows than
//! the source-row cap has left plus one, counts the candidates against the
//! memory budget, and does not write its row when either refuses. A candidate found
//! by `_key` counts against the memory budget in the same way.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use cognigraph_core::{
    CollectionType, Direction, DocumentId, FieldPredicate, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

/// One collection `m`: `absent` documents without `f`, then the given
/// documents. Records how many rows each list call returned and every write.
struct CountingBackend {
    docs: Vec<Value>,
    fetched: Mutex<Vec<usize>>,
    writes: Mutex<Vec<String>>,
}

impl CountingBackend {
    fn new(absent: usize, pad: usize, then: &[Value]) -> Self {
        let mut docs: Vec<Value> = (0..absent)
            .map(|n| json!({"_key": format!("k{n}"), "n": n, "pad": "x".repeat(pad)}))
            .collect();
        docs.extend(then.iter().cloned());
        Self {
            docs,
            fetched: Mutex::new(Vec::new()),
            writes: Mutex::new(Vec::new()),
        }
    }

    fn fetched(&self) -> Vec<usize> {
        std::mem::take(&mut *self.fetched.lock().unwrap())
    }

    fn writes(&self) -> Vec<String> {
        std::mem::take(&mut *self.writes.lock().unwrap())
    }
}

#[async_trait]
impl GraphBackend for CountingBackend {
    fn backend_name(&self) -> &str {
        "counting"
    }

    async fn list_documents_filtered(
        &self,
        _collection: &str,
        predicates: &[FieldPredicate],
        _fields: Option<&[String]>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        let rows: Vec<Value> = self
            .docs
            .iter()
            .filter(|doc| predicates.iter().all(|p| p.matches(doc)))
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .cloned()
            .collect();
        self.fetched.lock().unwrap().push(rows.len());
        Ok(rows)
    }

    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.list_documents_filtered(collection, &[], None, limit, offset)
            .await
    }

    async fn watch_writes(&self, collection: &str) -> Result<cognigraph_core::WriteWatch> {
        // No test has a second writer.
        Ok(cognigraph_core::WriteWatches::default().start(collection))
    }

    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        let key = doc["_key"].as_str().unwrap_or("new").to_string();
        self.writes.lock().unwrap().push(format!("insert {key}"));
        Ok(DocumentId::new(collection, &key))
    }
    async fn update_document(&self, _: &str, key: &str, patch: Value) -> Result<Value> {
        self.writes.lock().unwrap().push(format!("update {key}"));
        Ok(patch)
    }
    async fn get_document(&self, _: &str, key: &str) -> Result<Option<Value>> {
        Ok(self.docs.iter().find(|d| d["_key"] == key).cloned())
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

const NULL_UPSERT: &str = "UPSERT {f: null} INSERT {_key: \"z\"} UPDATE {n: 2} IN m RETURN NEW";

async fn run(
    backend: &CountingBackend,
    query: &str,
    budget: ExecutionBudget,
) -> std::result::Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadWrite,
        budget,
    )
    .await
}

fn source_rows(max: u64) -> ExecutionBudget {
    ExecutionBudget {
        max_source_rows: Some(max),
        ..ExecutionBudget::unlimited()
    }
}

fn memory(max: u64) -> ExecutionBudget {
    ExecutionBudget {
        max_memory_bytes: Some(max),
        ..ExecutionBudget::unlimited()
    }
}

#[tokio::test]
async fn a_null_search_over_the_row_cap_reads_one_candidate_past_it_and_writes_nothing() {
    let backend = CountingBackend::new(8, 10, &[]);
    assert_eq!(
        run(&backend, NULL_UPSERT, source_rows(2)).await,
        Err(ExecutionError::RowBudgetExceeded(2))
    );
    assert_eq!(backend.fetched(), [3]);
    assert_eq!(backend.writes(), Vec::<String>::new());
    // A non-null field still narrows the read; the null one is checked on
    // what it returns.
    assert_eq!(
        run(
            &backend,
            "UPSERT {f: null, n: 1} INSERT {_key: \"z\"} UPDATE {n: 2} IN m",
            source_rows(2)
        )
        .await,
        Ok(vec![])
    );
    assert_eq!(backend.fetched(), [1]);
    assert_eq!(backend.writes(), ["insert z"]);
    // Without a null field the search is exact: one candidate is enough,
    // capped or not.
    for budget in [source_rows(2), ExecutionBudget::unlimited()] {
        assert_eq!(
            run(
                &backend,
                "UPSERT {pad: \"xxxxxxxxxx\"} INSERT {_key: \"z\"} UPDATE {n: 2} IN m",
                budget
            )
            .await,
            Ok(vec![])
        );
        assert_eq!(backend.fetched(), [1]);
        assert_eq!(backend.writes(), ["update k0"]);
    }
}

#[tokio::test]
async fn a_null_search_finds_an_explicit_null_after_absent_fields_within_the_cap() {
    // Eight documents without `f`, then the one whose `f` is null.
    let backend = CountingBackend::new(8, 10, &[json!({"_key": "e", "f": null})]);
    let found = run(&backend, NULL_UPSERT, source_rows(9)).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(backend.fetched(), [9]);
    assert_eq!(backend.writes(), ["update e"]);
    // One row short of reaching it: refused, nothing written.
    assert_eq!(
        run(&backend, NULL_UPSERT, source_rows(8)).await,
        Err(ExecutionError::RowBudgetExceeded(8))
    );
    assert_eq!(backend.fetched(), [9]);
    assert_eq!(backend.writes(), Vec::<String>::new());
    // Uncapped, the read is not limited and finds it.
    assert_eq!(
        run(&backend, NULL_UPSERT, ExecutionBudget::unlimited())
            .await
            .map(|r| r.len()),
        Ok(1)
    );
    assert_eq!(backend.fetched(), [9]);
    assert_eq!(backend.writes(), ["update e"]);
    // Absent and null stay apart: with no explicit null, the search inserts.
    let backend = CountingBackend::new(8, 10, &[]);
    assert_eq!(
        run(&backend, NULL_UPSERT, ExecutionBudget::unlimited())
            .await
            .map(|r| r.len()),
        Ok(1)
    );
    assert_eq!(backend.writes(), ["insert z"]);
}

#[tokio::test]
async fn each_row_s_search_reads_what_the_cap_has_left() {
    let backend = CountingBackend::new(4, 10, &[json!({"_key": "e", "f": null, "g": 1})]);
    // The array counts two rows. The first search reads the five candidates
    // and updates `e`; the second has two rows left, reads three and is
    // refused.
    assert_eq!(
        run(
            &backend,
            "FOR i IN [1, 2] UPSERT {f: null} INSERT {_key: TO_STRING(i)} UPDATE {g: i} IN m",
            source_rows(9)
        )
        .await,
        Err(ExecutionError::RowBudgetExceeded(9))
    );
    assert_eq!(backend.fetched(), [5, 3]);
    assert_eq!(backend.writes(), ["update e"]);
}

#[tokio::test]
async fn null_search_candidates_count_against_the_memory_budget() {
    // Four candidates of 4 KiB each, under an 8 KiB budget.
    let backend = CountingBackend::new(4, 4096, &[]);
    assert_eq!(
        run(&backend, NULL_UPSERT, memory(8192)).await,
        Err(ExecutionError::MemoryBudgetExceeded(8192))
    );
    assert_eq!(backend.writes(), Vec::<String>::new());
    // With room for them, the search runs and inserts.
    assert_eq!(
        run(&backend, NULL_UPSERT, memory(64 * 1024))
            .await
            .map(|r| r.len()),
        Ok(1)
    );
    assert_eq!(backend.writes(), ["insert z"]);
    // They are released once the match is chosen: three rows that each read
    // them fit a budget that holds one row's candidates, not three.
    assert_eq!(
        run(
            &backend,
            "FOR i IN [1, 2, 3] UPSERT {f: null} INSERT {_key: TO_STRING(i)} UPDATE {n: 2} IN m",
            memory(32 * 1024)
        )
        .await,
        Ok(vec![])
    );
    assert_eq!(backend.writes(), ["insert 1", "insert 2", "insert 3"]);
}

/// What the budget counts for `b` below: 32, one field-map node, and per
/// field 16, its name and what its value holds beyond 32.
const MATCH_BYTES: u64 = 32 + 640 + (16 + 4 + 17) + (16 + 1) + (16 + 3 + 16 + 8192);

/// `b`, whose `f` is an explicit null, with 8 KiB of text.
fn large_match() -> CountingBackend {
    CountingBackend::new(
        0,
        0,
        &[json!({"_key": "b", "f": null, "pad": "x".repeat(8192)})],
    )
}

/// The smallest memory budget `query` answers within: the most the meter
/// held at once.
async fn smallest_budget(query: &str) -> u64 {
    let (mut refused, mut enough) = (0u64, 1 << 20);
    while enough - refused > 1 {
        let middle = refused + (enough - refused) / 2;
        match run(&large_match(), query, memory(middle)).await {
            Ok(_) => enough = middle,
            Err(error) => {
                assert_eq!(error, ExecutionError::MemoryBudgetExceeded(middle));
                refused = middle;
            }
        }
    }
    enough
}

#[tokio::test]
async fn a_candidate_found_by_key_costs_what_a_scanned_one_does() {
    for (search, written) in [
        // Matches by key, by key and the explicit null, and by a scan.
        (r#"{_key: "b"}"#, "update b"),
        (r#"{_key: "b", f: null}"#, "update b"),
        ("{f: null}", "update b"),
        // Read by key, then refused by the other field.
        (r#"{_key: "b", f: 1}"#, "insert z"),
        (r#"{_key: "b", absent: null}"#, "insert z"),
    ] {
        let query = format!("UPSERT {search} INSERT {{_key: \"z\"}} UPDATE {{n: 3}} IN m RETURN 1");
        assert_eq!(smallest_budget(&query).await, MATCH_BYTES, "{search}");
        // One byte short: refused before anything is written.
        let backend = large_match();
        assert_eq!(
            run(&backend, &query, memory(MATCH_BYTES - 1)).await,
            Err(ExecutionError::MemoryBudgetExceeded(MATCH_BYTES - 1)),
            "{search}"
        );
        assert_eq!(backend.writes(), Vec::<String>::new(), "{search}");
        assert_eq!(
            run(&backend, &query, memory(MATCH_BYTES)).await,
            Ok(vec![json!(1)]),
            "{search}"
        );
        assert_eq!(backend.writes(), [written], "{search}");
    }
    // A key that holds nothing costs nothing to keep.
    let backend = large_match();
    let absent = r#"UPSERT {_key: "c"} INSERT {_key: "z"} UPDATE {n: 3} IN m RETURN 1"#;
    assert_eq!(
        run(&backend, absent, memory(2048)).await,
        Ok(vec![json!(1)])
    );
    assert_eq!(backend.writes(), ["insert z"]);
}

#[tokio::test]
async fn an_upsert_match_is_counted_for_as_long_as_it_is_held() {
    for search in [r#"{_key: "b"}"#, "{f: null}"] {
        // Not read by RETURN: given back once it is chosen, so neither the
        // payload nor the next row's match is added to it.
        let rows = format!(
            "FOR i IN [1, 2, 3] UPSERT {search} INSERT {{_key: \"z\"}} \
             UPDATE {{n: LENGTH(\"{}\")}} IN m RETURN i",
            "y".repeat(8000)
        );
        let backend = large_match();
        assert_eq!(
            run(&backend, &rows, memory(MATCH_BYTES + 2048)).await,
            Ok(vec![json!(1), json!(2), json!(3)]),
            "{search}"
        );
        assert_eq!(backend.writes(), ["update b", "update b", "update b"]);
        // Read by RETURN as OLD: still held when RETURN copies its text, and
        // given back before the next row's match is read.
        let old = format!(
            "FOR i IN [1, 2, 3] UPSERT {search} INSERT {{_key: \"z\"}} \
             UPDATE {{n: 3}} IN m RETURN LENGTH(OLD.pad)"
        );
        let smallest = smallest_budget(&old).await;
        assert!(
            (MATCH_BYTES + 8192..2 * MATCH_BYTES + 2048).contains(&smallest),
            "{search}: {smallest}"
        );
    }
}
