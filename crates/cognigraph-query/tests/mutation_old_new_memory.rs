//! The documents a mutation holds so that `RETURN` can read `OLD` and `NEW`
//! count against the memory budget, the same for every kind of mutation.
//! `OLD` counts from when it is read until its row is done. `NEW` is weighed
//! before the write, from the document as it will be, and given back once the
//! row is written, so holding either never fails a row already written.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use async_trait::async_trait;
use cognigraph_core::{
    CogniGraphError, CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

/// One collection. Updates merge top-level fields, as the native store does,
/// and nothing is stamped, so every weight below is exact. Counts its reads.
struct Store {
    docs: Mutex<BTreeMap<String, Value>>,
    reads: Mutex<usize>,
}

impl Store {
    fn docs(&self) -> BTreeMap<String, Value> {
        self.docs.lock().unwrap().clone()
    }

    fn missing(key: &str) -> CogniGraphError {
        CogniGraphError::DocumentNotFound {
            collection: "m".into(),
            key: key.into(),
        }
    }
}

#[async_trait]
impl GraphBackend for Store {
    fn backend_name(&self) -> &str {
        "store"
    }
    async fn watch_writes(&self, collection: &str) -> Result<cognigraph_core::WriteWatch> {
        // No test has a second writer.
        Ok(cognigraph_core::WriteWatches::default().start(collection))
    }
    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        let key = doc["_key"].as_str().unwrap().to_string();
        self.docs.lock().unwrap().insert(key.clone(), doc);
        Ok(DocumentId::new(collection, &key))
    }
    async fn get_document(&self, _: &str, key: &str) -> Result<Option<Value>> {
        *self.reads.lock().unwrap() += 1;
        Ok(self.docs.lock().unwrap().get(key).cloned())
    }
    async fn update_document(&self, _: &str, key: &str, patch: Value) -> Result<Value> {
        let mut docs = self.docs.lock().unwrap();
        let doc = docs.get_mut(key).ok_or_else(|| Self::missing(key))?;
        for (field, value) in patch.as_object().unwrap() {
            doc[field] = value.clone();
        }
        Ok(doc.clone())
    }
    async fn replace_document(&self, _: &str, key: &str, doc: Value) -> Result<Value> {
        let mut docs = self.docs.lock().unwrap();
        *docs.get_mut(key).ok_or_else(|| Self::missing(key))? = doc.clone();
        Ok(doc)
    }
    async fn delete_document(&self, _: &str, key: &str) -> Result<bool> {
        Ok(self.docs.lock().unwrap().remove(key).is_some())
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

/// `b`, `c` and `d`, each with 8 KiB of text.
fn store() -> Store {
    let doc = |key: &str| json!({"_key": key, "n": 1, "pad": "x".repeat(8192)});
    Store {
        docs: Mutex::new(["b", "c", "d"].map(|key| (key.into(), doc(key))).into()),
        reads: Mutex::new(0),
    }
}

async fn run(
    store: &Store,
    query: &str,
    bytes: u64,
) -> std::result::Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        store,
        &HashMap::new(),
        QueryMode::ReadWrite,
        ExecutionBudget {
            max_memory_bytes: Some(bytes),
            ..ExecutionBudget::unlimited()
        },
    )
    .await
}

/// The smallest memory budget `query` answers within: the most the meter
/// held at once.
async fn smallest_budget(query: &str) -> u64 {
    let (mut refused, mut enough) = (0u64, 1 << 20);
    while enough - refused > 1 {
        let middle = refused + (enough - refused) / 2;
        match run(&store(), query, middle).await {
            Ok(_) => enough = middle,
            Err(error) => {
                assert_eq!(error, ExecutionError::MemoryBudgetExceeded(middle));
                refused = middle;
            }
        }
    }
    enough
}

/// An object of up to six fields.
const OBJECT: u64 = 32 + 640;
const KEY: u64 = 16 + 4 + 17;
const N: u64 = 16 + 1;
/// One stored document. Setting `n` leaves its weight as it is.
const STORED: u64 = OBJECT + KEY + N + (16 + 3 + 16 + 8192);

/// The budget `query` needs, and that one byte less refuses it before
/// anything is written.
async fn assert_needs(query: &str, bytes: u64) {
    assert_eq!(smallest_budget(query).await, bytes, "{query}");
    let refused = store();
    assert_eq!(
        run(&refused, query, bytes - 1).await,
        Err(ExecutionError::MemoryBudgetExceeded(bytes - 1)),
        "{query}"
    );
    assert_eq!(refused.docs(), store().docs(), "{query}");
    let written = store();
    run(&written, query, bytes).await.unwrap();
    assert_ne!(written.docs(), store().docs(), "{query}");
}

#[tokio::test]
async fn old_and_new_are_counted_before_the_row_is_written() {
    let update = r#"UPDATE "b" WITH {n: 3} IN m"#;
    let upsert = r#"UPSERT {_key: "b"} INSERT {_key: "z"} UPDATE {n: 3} IN m"#;
    for mutation in [update, upsert] {
        assert_needs(&format!("{mutation} RETURN OLD.n"), STORED).await;
        assert_needs(&format!("{mutation} RETURN NEW.n"), STORED).await;
        assert_needs(&format!("{mutation} RETURN [OLD.n, NEW.n]"), 2 * STORED).await;
    }
    // What a replacement holds is the document it is given.
    let replace = r#"REPLACE "b" WITH {n: 3} IN m"#;
    assert_needs(&format!("{replace} RETURN OLD.n"), STORED).await;
    assert_needs(&format!("{replace} RETURN NEW.n"), OBJECT + N).await;
    assert_needs(
        &format!("{replace} RETURN [OLD.n, NEW.n]"),
        STORED + OBJECT + N,
    )
    .await;
    assert_needs(r#"REMOVE "b" IN m RETURN OLD.n"#, STORED).await;
    // And so is what an insert holds, through `UPSERT` too.
    let inserted = OBJECT + KEY + N;
    assert_needs(r#"INSERT {_key: "z", n: 3} INTO m RETURN NEW.n"#, inserted).await;
    assert_needs(
        r#"UPSERT {_key: "y"} INSERT {_key: "z", n: 3} UPDATE {n: 4} IN m RETURN NEW.n"#,
        inserted,
    )
    .await;
}

#[tokio::test]
async fn new_is_weighed_as_the_document_the_update_leaves() {
    let text = "y".repeat(4096);
    // The name is long enough for the field to weigh more than reading the
    // literal does, so `NEW` sets the limit.
    let added = 16 + 21 + 16 + 4096;
    for mutation in [
        format!(r#"UPDATE "b" WITH {{more_text_than_before: "{text}"}} IN m"#),
        format!(
            r#"UPSERT {{_key: "b"}} INSERT {{_key: "z"}} UPDATE {{more_text_than_before: "{text}"}} IN m"#
        ),
    ] {
        assert_needs(&format!("{mutation} RETURN NEW.n"), STORED + added).await;
        assert_needs(
            &format!("{mutation} RETURN [OLD.n, NEW.n]"),
            2 * STORED + added,
        )
        .await;
    }
    // An update that makes the document small still holds the large one
    // while it evaluates the patch, whose empty string counts 48.
    assert_needs(
        r#"UPDATE "b" WITH {pad: ""} IN m RETURN NEW.n"#,
        STORED + 48,
    )
    .await;
    assert_needs(
        r#"UPDATE "b" WITH {pad: ""} IN m RETURN [OLD.n, NEW.n]"#,
        STORED + OBJECT + KEY + N + (16 + 3 + 16),
    )
    .await;
}

#[tokio::test]
async fn returning_the_whole_unstamped_new_document_fits_its_reservation() {
    // `NEW` is given back once written, so the copy `RETURN` makes of it has
    // the room that was checked before the write.
    for mutation in [
        r#"UPDATE "b" WITH {n: 3} IN m"#,
        r#"UPSERT {_key: "b"} INSERT {_key: "z"} UPDATE {n: 3} IN m"#,
    ] {
        assert_needs(&format!("{mutation} RETURN NEW"), STORED).await;
    }
    assert_needs(r#"REPLACE "b" WITH {n: 3} IN m RETURN NEW"#, OBJECT + N).await;
}

#[tokio::test]
async fn old_is_held_while_return_reads_it() {
    // The same for every mutation that has one: the document and the copy.
    for mutation in [
        r#"UPDATE "b" WITH {n: 3} IN m"#,
        r#"REPLACE "b" WITH {n: 3} IN m"#,
        r#"REMOVE "b" IN m"#,
        r#"UPSERT {_key: "b"} INSERT {_key: "z"} UPDATE {n: 3} IN m"#,
    ] {
        let query = format!("{mutation} RETURN OLD");
        assert_eq!(smallest_budget(&query).await, 2 * STORED, "{query}");
    }
}

#[tokio::test]
async fn each_row_gives_back_what_it_held() {
    // Three rows fit in one row's documents and a little for the rows.
    let keys = r#"FOR k IN ["b", "c", "d"]"#;
    let room = 2048;
    for (mutation, returned, bytes) in [
        ("UPDATE k WITH {n: 3} IN m", "OLD.n", STORED),
        ("UPDATE k WITH {n: 3} IN m", "NEW.n", STORED),
        ("UPDATE k WITH {n: 3} IN m", "[OLD.n, NEW.n]", 2 * STORED),
        (
            "REPLACE k WITH {n: 3} IN m",
            "[OLD.n, NEW.n]",
            STORED + OBJECT + N,
        ),
        ("REMOVE k IN m", "OLD.n", STORED),
        (
            "UPSERT {_key: k} INSERT {_key: k} UPDATE {n: 3} IN m",
            "[OLD.n, NEW.n]",
            2 * STORED,
        ),
        (
            "INSERT {_key: CONCAT(k, k), n: 3} INTO m",
            "NEW.n",
            OBJECT + KEY + 1 + N,
        ),
    ] {
        let query = format!("{keys} {mutation} RETURN {returned}");
        let rows = run(&store(), &query, bytes + room).await;
        assert_eq!(rows.map(|rows| rows.len()), Ok(3), "{query}");
    }
}

#[tokio::test]
async fn a_row_refused_later_leaves_the_earlier_rows_written() {
    let store = store();
    let small = json!({"_key": "a", "n": 1});
    store.docs.lock().unwrap().insert("a".into(), small);
    let query = r#"FOR k IN ["a", "b", "c"] UPDATE k WITH {n: 3} IN m RETURN NEW.n"#;
    assert_eq!(
        run(&store, query, 4096).await,
        Err(ExecutionError::MemoryBudgetExceeded(4096))
    );
    let n: Vec<Value> = store.docs().values().map(|doc| doc["n"].clone()).collect();
    assert_eq!(n, [3, 1, 1, 1]);
}

#[tokio::test]
async fn what_return_does_not_read_costs_nothing() {
    for (mutation, reads) in [
        (r#"UPDATE "b" WITH {n: 3} IN m"#, 0),
        (r#"REPLACE "b" WITH {n: 3} IN m"#, 0),
        (r#"REMOVE "b" IN m"#, 0),
        (r#"INSERT {_key: "z", n: 3} INTO m"#, 0),
    ] {
        for returned in ["", " RETURN 1"] {
            let store = store();
            run(&store, &format!("{mutation}{returned}"), 512)
                .await
                .unwrap();
            assert_eq!(*store.reads.lock().unwrap(), reads, "{mutation}{returned}");
        }
    }
    // Without a budget nothing is weighed, so an update that returns only
    // `NEW` does not read the document first.
    let store = store();
    parse_and_execute_backend_with_options(
        r#"UPDATE "b" WITH {n: 3} IN m RETURN NEW.n"#,
        &store,
        &HashMap::new(),
        QueryMode::ReadWrite,
        ExecutionBudget::unlimited(),
    )
    .await
    .unwrap();
    assert_eq!(*store.reads.lock().unwrap(), 0);
}

#[tokio::test]
async fn a_missing_document_is_still_reported_as_missing() {
    for mutation in [
        r#"UPDATE "nope" WITH {n: 3} IN m RETURN NEW.n"#,
        r#"UPDATE "nope" WITH {n: 3} IN m RETURN [OLD.n, NEW.n]"#,
        r#"REPLACE "nope" WITH {n: 3} IN m RETURN [OLD.n, NEW.n]"#,
    ] {
        let error = run(&store(), mutation, 4096).await.unwrap_err();
        assert!(
            !matches!(error, ExecutionError::MemoryBudgetExceeded(_)),
            "{mutation}: {error:?}"
        );
    }
    assert_eq!(
        run(&store(), r#"REMOVE "nope" IN m RETURN OLD"#, 4096).await,
        Ok(vec![Value::Null])
    );
}

#[tokio::test]
async fn unstamped_projection_fits_both_forms() {
    for statement in [
        r#"INSERT {_key:"a"} INTO m"#,
        r#"REPLACE "b" WITH {_key:"b"} IN m"#,
        r#"UPSERT {_key:"a"} INSERT {_key:"a"} UPDATE {} IN m"#,
    ] {
        let key = if statement.starts_with("REPLACE") {
            "b"
        } else {
            "a"
        };
        for projection in ["NEW._key", "NEW"] {
            let db = store();
            let row = json!({"_key":key});
            let expected = if projection == "NEW" {
                row.clone()
            } else {
                json!(key)
            };
            assert_eq!(
                run(&db, &format!("{statement} RETURN {projection}"), 750)
                    .await
                    .unwrap(),
                [expected]
            );
            assert_eq!(db.docs()[key], row);
        }
    }
}
