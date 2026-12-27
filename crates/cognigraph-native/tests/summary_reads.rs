//! `MIN`, `MAX` and `COUNT` as all that a query asks of its rows: the answer
//! of the engine that reads every document, without reading one, and a plan
//! that says which index gave it.

use std::collections::HashMap;
use std::path::PathBuf;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    ExecutionBudget, InMemoryDataset, QueryMode, parse_and_execute,
    parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let name = format!("cognigraph-summary-reads-{}", uuid::Uuid::new_v4());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn open(&self, storage: StorageMode) -> NativeBackend {
        let path = self.0.join(format!("{storage:?}.redb"));
        NativeBackend::open_with_modes(path, VectorMode::Sidecar, storage, 1 << 20).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 600 orders. Ten in a row have one total; some have none, or a text.
fn orders() -> Vec<Value> {
    let total = |n: usize| match n % 50 {
        7 => json!(null),
        8 => json!("unknown"),
        _ => json!(60 - n / 10),
    };
    let order = |n: usize| {
        let mut order = json!({"_key": format!("o{n:03}"), "total": total(n), "number": n,
            "customer": format!("c{}", n % 12), "at": {"day": n * 37 % 600}, "even": n.is_multiple_of(2), "group": n % 5,
            "weight": if n.is_multiple_of(2) { json!(n % 7) } else { json!((n % 7) as f64) }});
        if n % 50 == 9 {
            order.as_object_mut().unwrap().remove("total");
        }
        if n.is_multiple_of(3) {
            order["code"] = json!(format!("x{}", n % 30));
        }
        order
    };
    (0..600).map(order).collect()
}

async fn index(backend: &NativeBackend, collection: &str, fields: &str, kind: &str) {
    let fields: Vec<&str> = fields.split(", ").collect();
    let index: IndexDef = serde_json::from_value(json!({
        "index_type": "persistent", "fields": fields, "name": fields.join("_"),
        "unique": kind.contains("unique"), "sparse": kind.contains("sparse"),
    }))
    .unwrap();
    backend.ensure_index(collection, &index).await.unwrap();
}

async fn fill(backend: &NativeBackend) {
    let kind = CollectionType::Document;
    backend.ensure_collection("orders", kind).await.unwrap();
    backend.ensure_collection("empty", kind).await.unwrap();
    for (fields, kind) in [
        ("total", ""),
        ("at.day", ""),
        ("customer, total", ""),
        ("even", ""),
        ("weight", ""),
        ("code", "sparse"),
        ("number", "unique"),
        ("even, code", "sparse"),
        ("group, code", "sparse"),
        ("number, weight", "unique"),
    ] {
        index(backend, "orders", fields, kind).await;
    }
    index(backend, "empty", "total", "").await;
    backend.bulk_insert("orders", orders()).unwrap();
    for n in 0..40 {
        let ends = json!({"_key": format!("e{n:02}"), "_from": format!("n/{}", n % 4),
            "_to": format!("n/{}", n % 5), "since": n});
        backend.create_edge("links", ends).await.unwrap();
    }
}

/// The documents as the backend holds them, with what it adds to one.
async fn copy(backend: &NativeBackend, collections: &[&str]) -> InMemoryDataset {
    let mut data = InMemoryDataset::new();
    for &collection in collections {
        let rows = backend.list_documents(collection, None, None).await;
        data.insert_collection(collection, rows.unwrap());
    }
    data
}

async fn stores() -> (NativeBackend, InMemoryDataset) {
    let backend = NativeBackend::new();
    fill(&backend).await;
    let data = copy(&backend, &["orders", "empty", "links"]).await;
    (backend, data)
}

fn binds(query: &str) -> HashMap<String, Value> {
    let mut binds = HashMap::from([
        ("low".to_string(), json!(3)),
        ("none".to_string(), json!(null)),
        ("days".to_string(), json!([1, 2.0, 2, 900])),
    ]);
    binds.retain(|name, _| query.contains(&format!("@{name}")));
    binds
}

async fn plan(backend: &NativeBackend, verb: &str, query: &str) -> Value {
    let query = format!("{verb} {query}");
    let report = backend.query(&query, binds(&query)).await;
    report.unwrap_or_else(|e| panic!("{query}: {e}"))[0].take()
}

/// As text, in which `2` is not `2.0`.
fn text(rows: &[Value]) -> String {
    serde_json::to_string(rows).unwrap()
}

/// Queries, and by which index each of their results is known.
const KNOWN: &[(&str, &[(&str, &str)])] = &[
    (
        "FOR o IN orders COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "primary")],
    ),
    (
        "FOR o IN orders COLLECT AGGREGATE m = MIN(o.total) RETURN m",
        &[("m", "total")],
    ),
    (
        "FOR o IN orders COLLECT AGGREGATE m = max(o.total) RETURN m",
        &[("m", "total")],
    ),
    (
        "FOR o IN orders COLLECT AGGREGATE a = MIN(o.at.day), b = MAX(o.total), c = COUNT(o.total), d = COUNT(1), e = COUNT(o) \
         WITH COUNT INTO n RETURN [a, b, c, d, e, n]",
        &[
            ("a", "at.day"),
            ("b", "total"),
            ("c", "primary"),
            ("d", "primary"),
            ("e", "primary"),
            ("n", "primary"),
        ],
    ),
    (
        "FOR o IN orders COLLECT AGGREGATE a = MIN(o._key), b = MAX(o._key) RETURN [a, b]",
        &[("a", "primary"), ("b", "primary")],
    ),
    // `2` and `2.0` are equal: the one with the first key is kept.
    (
        "FOR o IN orders COLLECT AGGREGATE a = MIN(o.weight), b = MAX(o.weight) RETURN [a, b]",
        &[("a", "weight"), ("b", "weight")],
    ),
    // An index without the documents that have no value has the least and the
    // greatest one.
    (
        "FOR o IN orders COLLECT AGGREGATE a = MIN(o.code), b = MAX(o.code) RETURN [a, b]",
        &[("a", "code"), ("b", "code")],
    ),
    (
        "FOR o IN orders FILTER o.group == 2 COLLECT AGGREGATE a = MIN(o.code), b = MAX(o.code) RETURN [a, b]",
        &[("a", "group_code"), ("b", "group_code")],
    ),
    (
        "FOR o IN orders COLLECT AGGREGATE a = MIN(o.number), b = MAX(o.number) RETURN [a, b]",
        &[("a", "number"), ("b", "number")],
    ),
    // However wide the range.
    (
        "FOR o IN orders FILTER o.total >= 2 COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "total")],
    ),
    (
        "FOR o IN orders FILTER o.total > @low AND 40 >= o.total COLLECT AGGREGATE a = MIN(o.total), b = MAX(o.total), n = COUNT(1) \
         RETURN [a, b, n]",
        &[("a", "total"), ("b", "total"), ("n", "total")],
    ),
    (
        "FOR o IN orders FILTER o.total >= \"a\" COLLECT AGGREGATE a = MIN(o.total) WITH COUNT INTO n RETURN [a, n]",
        &[("a", "total"), ("n", "total")],
    ),
    (
        "FOR o IN orders FILTER o.total > 900 COLLECT AGGREGATE a = MIN(o.total), b = MAX(o.total) WITH COUNT INTO n RETURN [a, b, n]",
        &[("a", "total"), ("b", "total"), ("n", "total")],
    ),
    // Two bounds on one side, and two that leave nothing.
    (
        "FOR o IN orders FILTER o.total > 5 AND o.total > 9 FILTER o.total < 30 COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "total")],
    ),
    (
        "FOR o IN orders FILTER o.total > 9 AND o.total < 5 COLLECT AGGREGATE m = MAX(o.total) WITH COUNT INTO n RETURN [m, n]",
        &[("m", "total"), ("n", "total")],
    ),
    (
        "FOR o IN orders FILTER o.code >= \"x1\" COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "code")],
    ),
    (
        "FOR o IN orders FILTER o.number < 77.5 COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "number")],
    ),
    (
        "FOR o IN orders FILTER o._key > \"o100\" AND o._key <= \"o500\" COLLECT AGGREGATE a = MIN(o._key), b = MAX(o._key), n = COUNT(1) \
         RETURN [a, b, n]",
        &[("a", "primary"), ("b", "primary"), ("n", "primary")],
    ),
    (
        "FOR o IN orders FILTER o.even == true COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "even")],
    ),
    (
        "FOR o IN orders FILTER o.weight == 2 COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "weight")],
    ),
    (
        "FOR o IN orders FILTER o.at.day IN @days COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "at.day")],
    ),
    (
        "FOR o IN orders FILTER o.weight == 2 OR o.weight == 2.0 OR o.weight == 5 COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "weight")],
    ),
    (
        "FOR o IN orders FILTER o.weight IN [] COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "weight")],
    ),
    // `==` on the first field of an index, with and without a range.
    (
        "FOR o IN orders FILTER o.customer == \"c7\" COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "customer_total")],
    ),
    (
        "FOR o IN orders FILTER o.customer == \"c7\" COLLECT AGGREGATE a = MIN(o.total), b = MAX(o.total), n = COUNT(1) RETURN [a, b, n]",
        &[
            ("a", "customer_total"),
            ("b", "customer_total"),
            ("n", "customer_total"),
        ],
    ),
    (
        "FOR o IN orders FILTER o.customer == \"c9\" AND o.total < 20 COLLECT AGGREGATE a = MIN(o.total), b = MAX(o.total), n = COUNT(1) \
         RETURN [a, b, n]",
        &[
            ("a", "customer_total"),
            ("b", "customer_total"),
            ("n", "customer_total"),
        ],
    ),
    (
        "FOR o IN orders FILTER o.customer == \"c9\" AND o.total == 20 COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "customer_total")],
    ),
    (
        "FOR o IN orders FILTER o.customer == \"nobody\" COLLECT AGGREGATE m = MIN(o.total) WITH COUNT INTO n RETURN [m, n]",
        &[("m", "customer_total"), ("n", "customer_total")],
    ),
    (
        "FOR o IN orders FILTER o.even == false AND o.code > \"x2\" COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "even_code")],
    ),
    (
        "FOR e IN links FILTER e._from == \"n/1\" COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "adjacency")],
    ),
    (
        "FOR e IN links FILTER e._to == \"n/7\" COLLECT AGGREGATE n = COUNT(e.since) RETURN n",
        &[("n", "adjacency")],
    ),
    // Every edge of the collection, and a constant that no key can equal.
    (
        "FOR e IN links COLLECT WITH COUNT INTO n RETURN n",
        &[("n", "primary")],
    ),
    (
        "FOR o IN orders FILTER o._key > 5 COLLECT AGGREGATE m = MAX(o._key) WITH COUNT INTO n RETURN [m, n]",
        &[("m", "primary"), ("n", "primary")],
    ),
    // What follows the group sees it as ever.
    (
        "FOR o IN orders COLLECT AGGREGATE m = MAX(o.total) WITH COUNT INTO n FILTER n > 600 RETURN m",
        &[("m", "total"), ("n", "primary")],
    ),
    (
        "FOR o IN orders COLLECT AGGREGATE m = MAX(o.at.day) WITH COUNT INTO n LET s = m + n SORT s LIMIT 1 \
         RETURN { s, half: (FOR x IN [1, 2] FILTER x < n RETURN x * m) }",
        &[("m", "at.day"), ("n", "primary")],
    ),
    (
        "FOR o IN empty COLLECT AGGREGATE a = MIN(o.total), b = MAX(o.total) WITH COUNT INTO n RETURN [a, b, n]",
        &[("a", "total"), ("b", "total"), ("n", "primary")],
    ),
    // A name of the collection, given to a result.
    (
        "FOR o IN orders COLLECT WITH COUNT INTO o RETURN o",
        &[("o", "primary")],
    ),
];

#[tokio::test]
async fn min_max_and_count_are_known_without_a_document() {
    let (backend, data) = stores().await;
    for &(query, results) in KNOWN {
        let expected = parse_and_execute(query, &data, &binds(query)).unwrap();
        let found = backend.query(query, binds(query)).await.unwrap();
        assert_eq!(text(&found), text(&expected), "{query}");
        for verb in ["EXPLAIN", "EXPLAIN ANALYZE"] {
            let report = plan(&backend, verb, query).await;
            let source = &report["sources"][0];
            let told = source["aggregates"].as_object();
            let told = told.unwrap_or_else(|| panic!("{verb} {query}: {source}"));
            assert_eq!(told.len(), results.len(), "{verb} {query}");
            for &(name, index) in results {
                assert_eq!(told[name]["index"], index, "{verb} {query}: {name}");
            }
            assert_eq!(source.get("lookup"), None, "{verb} {query}");
            if verb == "EXPLAIN ANALYZE" {
                assert_eq!(source["rows"], 0, "{query}");
                if report["sources"].as_array().unwrap().len() == 1 {
                    assert_eq!(report["stats"]["source_rows"], 0, "{query}");
                }
                assert_eq!(report["stages"][0]["rows"], 0, "{query}");
            }
        }
    }
}

#[tokio::test]
async fn the_field_of_an_index_is_named_too() {
    let (backend, _) = stores().await;
    let query =
        "FOR o IN orders FILTER o.customer == \"c7\" COLLECT AGGREGATE m = MIN(o.total) RETURN m";
    let of_all = "FOR o IN orders COLLECT WITH COUNT INTO n RETURN n";
    for verb in ["EXPLAIN", "EXPLAIN ANALYZE"] {
        assert_eq!(
            plan(&backend, verb, query).await["sources"][0]["aggregates"],
            json!({"m": {"index": "customer_total", "field": "customer, total"}})
        );
        assert_eq!(
            plan(&backend, verb, of_all).await["sources"][0]["aggregates"],
            json!({"n": {"index": "primary", "field": "_key"}})
        );
    }
}

/// Queries whose results no index has, or not all of them.
const READ: &[&str] = &[
    // Another condition, or one that no index answers.
    "FOR o IN orders FILTER o.total > 5 AND o.even == true COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total != 5 COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total * 2 > 5 COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total == null COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total == @none COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total > @none COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total IN [1, null] COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total IN 1 COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total == 5 AND o.total == 6 COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total == 5 AND o.total > 6 COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.weight IN [1, 2] AND o.weight IN [2, 3] COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total == 5 OR o.even == true COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.total > 5 OR o.total == 1 COLLECT WITH COUNT INTO n RETURN n",
    // An index that has not every document of the answer.
    "FOR o IN orders FILTER o.even == true COLLECT AGGREGATE n = COUNT(1), m = MIN(o.total) RETURN [n, m]",
    "FOR o IN orders FILTER o.group == 2 COLLECT WITH COUNT INTO n RETURN n",
    "FOR o IN orders FILTER o.group == 2 COLLECT AGGREGATE m = MIN(o.code) WITH COUNT INTO n RETURN [m, n]",
    "FOR o IN orders FILTER o.number == 7 AND o.weight > 1 COLLECT WITH COUNT INTO n RETURN n",
    // Another aggregate, other values, a field without an index.
    "FOR o IN orders COLLECT AGGREGATE s = SUM(o.at.day), m = MIN(o.at.day) RETURN [s, m]",
    "FOR o IN orders COLLECT AGGREGATE s = COUNT_DISTINCT(o.at.day) RETURN s",
    "FOR o IN orders COLLECT AGGREGATE m = MIN(o.at.day * 2) RETURN m",
    "FOR o IN orders COLLECT AGGREGATE m = MIN(o.at) RETURN m",
    "FOR o IN orders COLLECT AGGREGATE m = MIN(o) RETURN m",
    // A field with a point in its name is not the field of the index.
    "FOR o IN orders COLLECT AGGREGATE m = MIN(o[\"at.day\"]) RETURN m",
    "FOR o IN orders COLLECT AGGREGATE m = MIN(1) RETURN m",
    "FOR o IN orders COLLECT AGGREGATE m = MIN(o._id) RETURN m",
    "FOR o IN orders FILTER o.at.day > 5 COLLECT AGGREGATE m = MIN(o.total) RETURN m",
    "FOR o IN orders FILTER o.total > 5 COLLECT AGGREGATE m = MIN(o._key) RETURN m",
    "FOR o IN orders COLLECT AGGREGATE n = COUNT(o.at.day / 2) RETURN n",
    // Groups, and rows that are kept.
    "FOR o IN orders COLLECT c = o.customer WITH COUNT INTO n SORT c RETURN [c, n]",
    "FOR o IN orders COLLECT AGGREGATE m = MIN(o.total) INTO g = o._key RETURN [m, LENGTH(g)]",
    // More than the rows of one collection.
    "FOR o IN orders FOR x IN [1, 2] COLLECT WITH COUNT INTO n RETURN n",
    "FOR x IN [1, 2] FOR o IN orders COLLECT AGGREGATE m = MIN(o.total) WITH COUNT INTO n RETURN [m, n]",
    "FOR o IN orders LET d = o.total COLLECT AGGREGATE m = MIN(d) RETURN m",
    "FOR o IN orders LET d = o.total COLLECT AGGREGATE m = MIN(o.total) RETURN [m]",
];

#[tokio::test]
async fn what_no_index_has_is_read_as_before() {
    let (backend, data) = stores().await;
    for &query in READ {
        let expected = parse_and_execute(query, &data, &binds(query));
        let found = backend.query(query, binds(query)).await;
        match expected {
            Ok(expected) => assert_eq!(text(&found.unwrap()), text(&expected), "{query}"),
            Err(_) => {
                assert!(found.is_err(), "{query}");
                continue;
            }
        }
        let analyzed = plan(&backend, "EXPLAIN ANALYZE", query).await;
        let sources = analyzed["sources"].as_array().unwrap();
        assert!(
            sources.iter().all(|s| s.get("aggregates").is_none()),
            "{query}: {analyzed}"
        );
    }
}

/// What a bind variable holds is not known before the query runs.
#[tokio::test]
async fn explain_does_not_promise_what_it_can_tell_it_cannot() {
    let (backend, _) = stores().await;
    for &query in READ {
        let source = &plan(&backend, "EXPLAIN", query).await["sources"][0];
        let told = source.get("aggregates").is_some();
        assert_eq!(told, query.contains("@none"), "{query}: {source}");
    }
}

#[tokio::test]
async fn a_collection_that_is_not_there_has_no_count() {
    let (backend, _) = stores().await;
    let query = "FOR o IN nothing COLLECT WITH COUNT INTO n RETURN n";
    let kept = "FOR o IN nothing COLLECT n = 1 WITH COUNT INTO m RETURN m";
    let counted = backend.query(query, HashMap::new()).await;
    let read = backend.query(kept, HashMap::new()).await;
    assert_eq!(counted.is_err(), read.is_err());
    if let (Err(counted), Err(read)) = (counted, read) {
        assert_eq!(counted.to_string(), read.to_string());
    }
}

/// An index that is dropped answers nothing any more.
#[tokio::test]
async fn without_its_index_a_result_is_read_again() {
    let (backend, data) = stores().await;
    let query = "FOR o IN orders FILTER o.weight >= 2 COLLECT AGGREGATE m = MAX(o.weight) WITH COUNT INTO n RETURN [m, n]";
    let expected = parse_and_execute(query, &data, &HashMap::new()).unwrap();
    for known in [true, false] {
        let found = backend.query(query, HashMap::new()).await.unwrap();
        assert_eq!(text(&found), text(&expected));
        let source = &plan(&backend, "EXPLAIN ANALYZE", query).await["sources"][0];
        assert_eq!(source.get("aggregates").is_some(), known, "{source}");
        backend.drop_index("orders", "weight").await.unwrap();
    }
}

#[tokio::test]
async fn a_subquery_is_known_once_for_all_rows() {
    let (backend, data) = stores().await;
    for (query, known) in [
        (
            "RETURN (FOR o IN orders COLLECT WITH COUNT INTO n RETURN n)[0]",
            true,
        ),
        (
            "FOR x IN [1, 2, 3] LET m = (FOR o IN orders FILTER o.total > 5 COLLECT AGGREGATE m = MIN(o.total) RETURN m) RETURN [x, m]",
            true,
        ),
        (
            "FOR x IN [] LET m = (FOR o IN orders COLLECT WITH COUNT INTO n RETURN n) RETURN [x, m]",
            true,
        ),
        // Each row has other documents.
        (
            "FOR c IN [\"c1\", \"c2\"] LET n = (FOR o IN orders FILTER o.customer == c COLLECT WITH COUNT INTO n RETURN n) RETURN n",
            false,
        ),
    ] {
        let expected = parse_and_execute(query, &data, &HashMap::new()).unwrap();
        let found = backend.query(query, HashMap::new()).await.unwrap();
        assert_eq!(text(&found), text(&expected), "{query}");
        let report = plan(&backend, "EXPLAIN ANALYZE", query).await;
        let sources = report["sources"].as_array().unwrap();
        let orders = sources.iter().find(|s| s["collection"] == "orders");
        let told = orders.unwrap().get("aggregates").is_some();
        assert_eq!(told, known, "{query}: {report}");
    }
}

/// A value that needs a document read during the run has the run repeated.
#[tokio::test]
async fn a_result_is_still_there_when_the_run_is_repeated() {
    let (backend, data) = stores().await;
    for query in [
        "FOR o IN orders COLLECT AGGREGATE k = MAX(o._key) RETURN DOCUMENT(CONCAT(\"orders/\", k)).total",
        "FOR o IN orders COLLECT AGGREGATE k = MAX(o._key) LET d = DOCUMENT(CONCAT(\"orders/\", k)) \
         RETURN DOCUMENT(CONCAT(\"orders/o00\", d.number - 594)).number",
    ] {
        let expected = parse_and_execute(query, &data, &HashMap::new()).unwrap();
        let found = backend.query(query, HashMap::new()).await.unwrap();
        assert_eq!(text(&found), text(&expected), "{query}");
        assert_ne!(found, [Value::Null], "{query}");
    }
}

#[tokio::test]
async fn a_result_can_be_written() {
    let (backend, _) = stores().await;
    let run = |query: &'static str| {
        let (backend, binds, mode) = (&backend, HashMap::new(), QueryMode::ReadWrite);
        async move {
            let budget = ExecutionBudget::unlimited();
            parse_and_execute_backend_with_options(query, backend, &binds, mode, budget)
                .await
                .unwrap()
        }
    };
    let next = "FOR m IN (FOR o IN orders COLLECT AGGREGATE m = MAX(o.number) RETURN m) \
                INSERT { _key: CONCAT(\"n\", m + 1), number: m + 1 } INTO orders RETURN NEW.number";
    assert_eq!(run(next).await, [600]);
    assert_eq!(run(next).await, [601]);
    let count = "FOR o IN orders COLLECT WITH COUNT INTO n RETURN n";
    assert_eq!(run(count).await, [602]);
    run("FOR o IN orders FILTER o.number >= 300 REMOVE o._key IN orders").await;
    assert_eq!(run(count).await, [300]);
    assert_eq!(
        run("FOR o IN orders COLLECT AGGREGATE m = MAX(o.number) RETURN m").await,
        [299]
    );
}

/// A value that is written in another way without being another value is
/// given as it is written now.
#[tokio::test]
async fn a_value_has_the_spelling_it_was_written_with_last() {
    let dir = TempDir::new();
    for backend in [
        NativeBackend::new(),
        dir.open(StorageMode::Resident),
        dir.open(StorageMode::Paged),
    ] {
        index(&backend, "docs", "v", "").await;
        let query = "FOR d IN docs COLLECT AGGREGATE a = MIN(d.v), b = MAX(d.v) WITH COUNT INTO n RETURN [a, b, n]";
        let told = async || text(&backend.query(query, HashMap::new()).await.unwrap());
        for (key, v) in [("a", json!(1)), ("b", json!({"x": 1}))] {
            let doc = json!({"_key": key, "v": v});
            backend.create_document("docs", doc).await.unwrap();
        }
        assert_eq!(told().await, r#"[[1,{"x":1},2]]"#);
        let doc = json!({"v": 1.0});
        backend.update_document("docs", "a", doc).await.unwrap();
        assert_eq!(told().await, r#"[[1.0,{"x":1},2]]"#);
        let doc = json!({"v": {"x": 1.0}});
        backend.replace_document("docs", "b", doc).await.unwrap();
        assert_eq!(told().await, r#"[[1.0,{"x":1.0},2]]"#);
    }
}

/// What a query may read counts documents, and none is read.
#[tokio::test]
async fn a_result_known_from_an_index_is_not_charged_as_documents() {
    let (backend, _) = stores().await;
    let run = |query: &'static str, budget: ExecutionBudget| {
        let backend = &backend;
        async move {
            let (binds, mode) = (HashMap::new(), QueryMode::ReadOnly);
            parse_and_execute_backend_with_options(query, backend, &binds, mode, budget).await
        }
    };
    let few = || ExecutionBudget {
        max_source_rows: Some(3),
        max_intermediate_rows: Some(3),
        max_memory_bytes: Some(4096),
        ..ExecutionBudget::unlimited()
    };
    let known = "FOR o IN orders COLLECT AGGREGATE m = MIN(o.total) WITH COUNT INTO n RETURN n";
    assert_eq!(run(known, few()).await.unwrap(), [600]);
    let read = "FOR o IN orders COLLECT AGGREGATE m = MIN(o.even) INTO g = 1 RETURN m";
    assert!(run(read, few()).await.is_err());
    // A value is held like any other: a long text needs room.
    let long = json!({"_key": "long", "total": "z".repeat(10_000)});
    backend.create_document("orders", long).await.unwrap();
    let last = "FOR o IN orders COLLECT AGGREGATE m = MAX(o.total) RETURN 1";
    let error = run(last, few()).await.unwrap_err();
    assert!(error.to_string().contains("memory"), "{error}");
}

/// A small reproducible generator.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }

    fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.roll(of.len())]
    }
}

/// Values of every kind, with equal ones that are written differently.
fn values() -> Vec<Value> {
    vec![
        json!(null),
        json!(false),
        json!(true),
        json!(-1),
        json!(-1.0),
        json!(0),
        json!(0.0),
        json!(-0.0),
        json!(2),
        json!(2.0),
        json!(2.5),
        json!(9_007_199_254_740_992_u64),
        json!(9_007_199_254_740_992.0),
        json!(9_007_199_254_740_993_u64),
        json!(u64::MAX),
        json!(1e300),
        json!(""),
        json!("a"),
        json!("a\u{0}"),
        json!("b"),
        json!("é"),
        json!([]),
        json!([1]),
        json!([1.0]),
        json!({}),
        json!({"a": 1}),
        json!({"a": 1.0}),
    ]
}

fn document(dice: &mut Dice, values: &[Value]) -> Value {
    let mut doc = json!({});
    for field in ["a", "b", "c"] {
        if dice.roll(6) > 0 {
            doc[field] = dice.pick(values).clone();
        }
    }
    doc
}

fn condition(dice: &mut Dice, values: &[Value]) -> String {
    let path = *dice.pick(&["o.a", "o.a", "o.b", "o.b", "o.c", "o._key"]);
    let mut value = || match path {
        "o._key" if dice.roll(8) > 0 => format!("\"k{}\"", dice.roll(40)),
        _ => {
            // The language has no negative zero but as a sum of signs.
            let text = dice.pick(values).to_string();
            if text == "-0.0" { "0.0".into() } else { text }
        }
    };
    let (first, second) = (value(), value());
    match dice.roll(9) {
        0..=2 => format!("{path} == {first}"),
        3 => format!("{path} >= {first}"),
        4 => format!("{path} < {first}"),
        5 => format!("{path} > {first} AND {path} <= {second}"),
        6 => format!("{path} IN [{first}, {second}]"),
        7 => format!("{path} <= {first}"),
        _ => format!("{path} != {first}"),
    }
}

fn question(dice: &mut Dice, values: &[Value]) -> String {
    let filters: Vec<String> = (0..dice.roll(3))
        .map(|_| format!("FILTER {}", condition(dice, values)))
        .collect();
    let results: Vec<String> = (0..1 + dice.roll(3))
        .map(|n| {
            let function = *dice.pick(&["MIN", "MAX", "COUNT"]);
            let path = *dice.pick(&["o.a", "o.a", "o.b", "o.c", "o._key"]);
            format!("r{n} = {function}({path})")
        })
        .collect();
    let names: Vec<String> = (0..results.len()).map(|n| format!("r{n}")).collect();
    format!(
        "FOR o IN docs {} COLLECT AGGREGATE {} WITH COUNT INTO n RETURN [{}, n]",
        filters.join(" "),
        results.join(", "),
        names.join(", ")
    )
}

/// Every storage mode agrees with the engine that reads all documents, before
/// and after writes, and when a store is opened again.
#[tokio::test]
async fn random_questions_have_the_answers_of_a_scan() {
    let dir = TempDir::new();
    let values = values();
    let mut backends = vec![
        ("memory", NativeBackend::new()),
        ("resident", dir.open(StorageMode::Resident)),
        ("paged", dir.open(StorageMode::Paged)),
    ];
    for (_, backend) in &backends {
        let kind = CollectionType::Document;
        backend.ensure_collection("docs", kind).await.unwrap();
        for (fields, kind) in [
            ("a", ""),
            ("b", "sparse"),
            ("a, b", ""),
            ("b, c", "sparse"),
            ("c, a, b", ""),
        ] {
            index(backend, "docs", fields, kind).await;
        }
    }
    let mut dice = Dice(0x5EED_2026);
    let mut known = 0;
    for round in 0..12 {
        for _ in 0..25 {
            let key = format!("k{}", dice.roll(40));
            let mut doc = document(&mut dice, &values);
            let what = dice.roll(4);
            for (mode, backend) in &backends {
                let there = backend.get_document("docs", &key).await.unwrap().is_some();
                let done = match (there, what) {
                    (true, 0) => backend.delete_document("docs", &key).await.map(drop),
                    (true, 1) => {
                        let replaced = backend.replace_document("docs", &key, doc.clone()).await;
                        replaced.map(drop)
                    }
                    (true, _) => {
                        let updated = backend.update_document("docs", &key, doc.clone()).await;
                        updated.map(drop)
                    }
                    (false, _) => {
                        doc["_key"] = json!(key);
                        let made = backend.create_document("docs", doc.clone()).await;
                        doc.as_object_mut().unwrap().remove("_key");
                        made.map(drop)
                    }
                };
                done.unwrap_or_else(|e| panic!("{mode}: {e}"));
            }
        }
        if round == 6 {
            backends.truncate(1);
            backends.push(("resident again", dir.open(StorageMode::Resident)));
            backends.push(("paged again", dir.open(StorageMode::Paged)));
        }
        let data = copy(&backends[0].1, &["docs"]).await;
        for _ in 0..150 {
            let query = question(&mut dice, &values);
            let expected = parse_and_execute(&query, &data, &HashMap::new()).unwrap();
            for (mode, backend) in &backends {
                let found = backend.query(&query, HashMap::new()).await;
                let found = found.unwrap_or_else(|e| panic!("{mode}: {query}: {e}"));
                assert_eq!(text(&found), text(&expected), "{mode}: {query}");
            }
            let source = &plan(&backends[0].1, "EXPLAIN ANALYZE", &query).await["sources"][0];
            known += usize::from(source.get("aggregates").is_some());
        }
    }
    // Of 1,800 questions; the others test that they are read.
    assert!(known > 300, "only {known} were known from an index");
}
