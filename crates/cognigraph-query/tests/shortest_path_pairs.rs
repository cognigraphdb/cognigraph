//! A traversal whose start or target is read from a row: one search for each
//! distinct pair, all fields it needs fetched, every search charged.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use cognigraph_core::{
    CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result, SearchHit,
    TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_query::{
    Control, ExecutionBudget, ExecutionError, InMemoryDataset, QueryMode, parse_and_execute,
    parse_and_execute_backend_controlled,
};
use serde_json::{Value, json};

/// The rows of `pairs`, and three paths to every target in `n` but `n/far`.
/// Records each search and the fields asked for.
#[derive(Default)]
struct Paths {
    pairs: Vec<Value>,
    searches: Mutex<Vec<(String, Option<String>)>>,
    fields: Mutex<Vec<Vec<String>>>,
    /// The first search takes this long.
    slow: Option<Duration>,
}

impl Paths {
    fn over(pairs: Value) -> Self {
        Self {
            pairs: pairs.as_array().unwrap().clone(),
            ..Self::default()
        }
    }

    fn searches(&self) -> Vec<(String, Option<String>)> {
        std::mem::take(&mut *self.searches.lock().unwrap())
    }
}

#[async_trait]
impl GraphBackend for Paths {
    fn backend_name(&self) -> &str {
        "paths"
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        let target = opts.target.as_ref().map(|target| target.vertex.clone());
        let first = {
            let mut searches = self.searches.lock().unwrap();
            searches.push((start.to_string(), target.clone()));
            searches.len() == 1
        };
        if let Some(slow) = self.slow.filter(|_| first) {
            std::thread::sleep(slow);
        }
        let end = target.unwrap_or_else(|| "n/next".into());
        let paths = match end.as_str() {
            "n/far" => 0,
            _ => opts.target.as_ref().map_or(1, |target| target.k.min(3)),
        };
        let path = |n: usize| {
            let path = json!({"vertices": [{"_id": start}, {"_id": end}],
                "edges": [{"_id": format!("rel/{n}")}], "depth": 1, "score": 0.8});
            serde_json::from_value(path).unwrap()
        };
        Ok((1..=paths).map(path).collect())
    }
    async fn list_documents(
        &self,
        _: &str,
        _: Option<usize>,
        _: Option<usize>,
    ) -> Result<Vec<Value>> {
        Ok(self.pairs.clone())
    }
    async fn list_documents_projected(
        &self,
        _: &str,
        fields: &[String],
        _: Option<usize>,
        _: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.fields.lock().unwrap().push(fields.to_vec());
        let only = |pair: &Value| {
            let kept = fields
                .iter()
                .filter_map(|name| Some((name.clone(), pair.get(name)?.clone())));
            Value::Object(kept.collect())
        };
        Ok(self.pairs.iter().map(only).collect())
    }
    async fn get_document(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        let id = format!("{collection}/{key}");
        Ok((key != "gone").then(|| json!({"_key": key, "_id": id, "ref": "n/b"})))
    }
    async fn vector_search(
        &self,
        _: &str,
        _: &[f64],
        _: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        unimplemented!()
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

async fn run(
    backend: &Paths,
    query: &str,
    binds: Value,
    budget: ExecutionBudget,
) -> std::result::Result<Vec<Value>, ExecutionError> {
    let binds: HashMap<String, Value> = binds.as_object().unwrap().clone().into_iter().collect();
    parse_and_execute_backend_controlled(
        query,
        backend,
        &binds,
        QueryMode::ReadOnly,
        budget,
        Control::default(),
    )
    .await
}

fn between(start: &str, target: &str) -> (String, Option<String>) {
    (start.to_string(), Some(target.to_string()))
}

const PAIRS: &str = "FOR d IN pairs FOR v IN 1..5 OUTBOUND d.a TO d.b rel RETURN v._id";

#[tokio::test]
async fn the_field_a_target_reads_is_fetched() {
    let backend = Paths::over(json!([{"a": "n/1", "b": "n/2", "c": 1}]));
    let found = run(&backend, PAIRS, json!({}), ExecutionBudget::unlimited()).await;
    assert_eq!(found, Ok(vec![json!("n/2")]));
    assert_eq!(*backend.fields.lock().unwrap(), [["a", "b"]]);
}

#[tokio::test]
async fn each_pair_is_searched_once() {
    let backend = Paths::over(json!([
        {"a": "n/1", "b": "n/2"}, {"a": "n/1", "b": "n/3"},
        {"a": "n/1", "b": "n/2"}, {"a": "n/2", "b": "n/1"},
    ]));
    let found = run(&backend, PAIRS, json!({}), ExecutionBudget::unlimited()).await;
    assert_eq!(
        found,
        Ok(["n/2", "n/3", "n/2", "n/1"].map(Value::from).to_vec())
    );
    let mut searches = backend.searches();
    searches.sort();
    let wanted = [
        between("n/1", "n/2"),
        between("n/1", "n/3"),
        between("n/2", "n/1"),
    ];
    assert_eq!(searches, wanted);
    // One end from the row and one bound, on either side.
    for (ends, wanted) in [
        (
            "@x TO d.b",
            vec![
                between("n/x", "n/1"),
                between("n/x", "n/2"),
                between("n/x", "n/3"),
            ],
        ),
        (
            "d.a TO @x",
            vec![between("n/1", "n/x"), between("n/2", "n/x")],
        ),
        // Neither: once for all rows.
        ("@x TO @x", vec![between("n/x", "n/x")]),
    ] {
        let query = PAIRS.replace("d.a TO d.b", ends);
        let binds = json!({"x": "n/x"});
        let found = run(&backend, &query, binds, ExecutionBudget::unlimited()).await;
        assert_eq!(found.map(|rows| rows.len()), Ok(4), "{ends}");
        let mut searches = backend.searches();
        searches.sort();
        assert_eq!(searches, wanted, "{ends}");
    }
}

#[tokio::test]
async fn an_end_may_come_from_a_document() {
    let backend = Paths::over(json!([{"a": "n/1", "b": "n/2"}, {"a": "n/gone", "b": "n/2"}]));
    for (ends, wanted) in [
        ("DOCUMENT(d.a).ref TO d.b", vec![between("n/b", "n/2")]),
        ("d.b TO DOCUMENT(d.a).ref", vec![between("n/2", "n/b")]),
        // One end that reads the row is enough for both to be read with it.
        ("DOCUMENT(\"n/1\").ref TO d.b", vec![between("n/b", "n/2")]),
        (
            "DOCUMENT(d.a).ref TO DOCUMENT(d.b).ref",
            vec![between("n/b", "n/b")],
        ),
    ] {
        let query = PAIRS.replace("d.a TO d.b", ends);
        let found = run(&backend, &query, json!({}), ExecutionBudget::unlimited()).await;
        assert!(found.is_ok(), "{ends}: {found:?}");
        assert_eq!(backend.searches(), wanted, "{ends}");
    }
}

/// Rows of any kind stand in a collection, and one that names no document has
/// no path. In memory too.
#[tokio::test]
async fn a_row_without_an_end_is_left_out() {
    let pairs = json!([
        {"_key": "1", "a": "n/1", "b": null}, {"_key": "2", "a": "n/1", "b": 5},
        {"_key": "3", "a": "n/1"}, {"_key": "4", "a": ["n/1"], "b": "n/2"},
        {"_key": "5", "a": "n/1", "b": "n/2"},
    ]);
    let backend = Paths::over(pairs.clone());
    let found = run(&backend, PAIRS, json!({}), ExecutionBudget::unlimited()).await;
    assert_eq!(found, Ok(vec![json!("n/2")]));
    assert_eq!(backend.searches(), [between("n/1", "n/2")]);
    let memory = InMemoryDataset::new()
        .with_collection("pairs", pairs.as_array().unwrap().clone())
        .with_collection(
            "rel",
            vec![json!({"_key": "1", "_from": "n/1", "_to": "n/2"})],
        );
    let found = parse_and_execute(PAIRS, &memory, &HashMap::new());
    assert_eq!(found, Ok(vec![json!("n/2")]));
}

/// A value that is the same for every row is checked before the run, whatever
/// the other end is.
#[tokio::test]
async fn a_bound_end_of_a_wrong_kind_is_an_error() {
    let backend = Paths::over(json!([{"a": "n/1", "b": "n/2"}]));
    let memory = InMemoryDataset::new()
        .with_collection("pairs", backend.pairs.clone())
        .with_collection("rel", Vec::new());
    let start = |got: &str| ExecutionError::TraversalStartNotId(got.into());
    let target = |got: &str| ExecutionError::TraversalTargetNotId(got.into());
    for (ends, x, wanted) in [
        ("@x TO d.b", json!(5), start("a number")),
        ("d.a TO @x", json!(5), target("a number")),
        ("\"n/1\" TO @x", Value::Null, target("null")),
        ("@x TO \"n/2\"", json!(["n/1"]), start("an array")),
        ("d.a TO @x.id", json!({"id": true}), target("a boolean")),
        (
            "d.a TO MERGE(@x, {})",
            json!({"id": 1}),
            target("an object"),
        ),
    ] {
        let query = PAIRS.replace("d.a TO d.b", ends);
        let binds = json!({"x": x});
        let found = run(&backend, &query, binds, ExecutionBudget::unlimited()).await;
        assert_eq!(found, Err(wanted.clone()), "{ends}");
        let binds = HashMap::from([("x".to_string(), x)]);
        let found = parse_and_execute(&query, &memory, &binds);
        assert_eq!(found, Err(wanted), "in memory: {ends}");
    }
    assert_eq!(backend.searches(), []);
    let message = target("null").to_string();
    assert_eq!(
        message,
        "traversal target must be a document id string, got null"
    );
}

/// A search costs its time whether it finds a path or not.
#[tokio::test]
async fn a_search_without_a_path_is_charged() {
    let rows = |max: u64| ExecutionBudget {
        max_source_rows: Some(max),
        ..ExecutionBudget::unlimited()
    };
    let pairs: Vec<Value> = (0..5)
        .map(|n| json!({"a": format!("n/{n}"), "b": "n/far"}))
        .collect();
    let backend = Paths::over(json!(pairs));
    // Five rows are scanned, then five searches run.
    assert_eq!(run(&backend, PAIRS, json!({}), rows(10)).await, Ok(vec![]));
    assert_eq!(backend.searches().len(), 5);
    let refused = run(&backend, PAIRS, json!({}), rows(9)).await;
    assert!(
        matches!(refused, Err(ExecutionError::RowBudgetExceeded(_))),
        "{refused:?}"
    );
    let single = "FOR v IN 1..5 OUTBOUND @a TO \"n/far\" rel RETURN v";
    let one = json!({"a": "n/1"});
    assert_eq!(
        run(&backend, single, one.clone(), rows(1)).await,
        Ok(vec![])
    );
    let sent = backend.searches().len();
    let refused = run(&backend, single, one, rows(0)).await;
    assert!(
        matches!(refused, Err(ExecutionError::RowBudgetExceeded(_))),
        "{refused:?}, after {sent}"
    );
    assert_eq!(backend.searches(), []);
}

/// The first path is paid for with the search, each one after it by itself.
#[tokio::test]
async fn every_path_after_the_first_is_charged() {
    let rows = |max: u64| ExecutionBudget {
        max_source_rows: Some(max),
        ..ExecutionBudget::unlimited()
    };
    let backend = Paths::over(json!([{"a": "n/1", "b": "n/2"}, {"a": "n/1", "b": "n/far"}]));
    let several = |ends: &str| PAIRS.replace("d.a TO d.b rel", ends);
    for (query, needed, found) in [
        // Two rows, two searches and two paths more, and as in any traversal
        // from a row one for each path that the row gets.
        (several("d.a TO d.b rel OPTIONS { k: 9 }"), 9, 3),
        (several("d.a TO d.b rel OPTIONS { k: 2 }"), 7, 2),
        (several("d.a TO d.b rel"), 5, 1),
        // One search for all rows.
        (several("\"n/1\" TO \"n/2\" rel OPTIONS { k: 9 }"), 5, 6),
    ] {
        let enough = run(&backend, &query, json!({}), rows(needed)).await;
        assert_eq!(enough.map(|rows| rows.len()), Ok(found), "{query}");
        let refused = run(&backend, &query, json!({}), rows(needed - 1)).await;
        assert!(
            matches!(refused, Err(ExecutionError::RowBudgetExceeded(_))),
            "{query}: {refused:?}"
        );
    }
}

#[tokio::test]
async fn no_search_is_sent_after_the_time_is_up() {
    let pairs: Vec<Value> = (0..40)
        .map(|n| json!({"a": format!("n/{n}"), "b": "n/far"}))
        .collect();
    let backend = Paths {
        slow: Some(Duration::from_millis(100)),
        ..Paths::over(json!(pairs))
    };
    // The first search takes longer than the whole query may.
    let budget = ExecutionBudget {
        time_budget_ms: Some(25),
        ..ExecutionBudget::unlimited()
    };
    let found = run(&backend, PAIRS, json!({}), budget).await;
    assert_eq!(found, Err(ExecutionError::TimeBudgetExceeded));
    assert!(backend.searches().len() <= 1);
}
