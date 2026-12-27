//! A join reads only the documents its outer rows can match, when those rows
//! are few: `EXPLAIN ANALYZE` reports how many were read, for how many
//! values, and through which index. Every other join reads the collection.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use cognigraph_query::{ExecutionBudget, QueryMode, parse_and_execute_backend_with_options};
use serde_json::{Value, json};

/// Two orders each, so 50 of the 400 orders may be looked up.
const PEOPLE: usize = 200;
const ORDERS: usize = 400;

fn index(field: &str) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec![field.to_string()],
        unique: false,
        sparse: false,
        name: Some(format!("by_{field}")),
    }
}

async fn seeded() -> NativeBackend {
    let backend = NativeBackend::new();
    for name in ["people", "orders", "items"] {
        backend
            .ensure_collection(name, CollectionType::Document)
            .await
            .unwrap();
    }
    backend
        .ensure_collection("placed", CollectionType::Edge)
        .await
        .unwrap();
    backend.ensure_index("orders", &index("c")).await.unwrap();
    backend.ensure_index("items", &index("o")).await.unwrap();
    let people = (0..PEOPLE)
        .map(|i| {
            json!({"_key": format!("p{i:03}"), "k": format!("p{i:03}"), "n": i,
                   "name": format!("Person {i}"), "friends": ["p001", "p002", 5],
                   "team": i % 4, "note": if i == 7 { "seven lucky" } else { "plain" },
                   "essay": "word ".repeat(300), "scores": vec![i; 40]})
        })
        .collect();
    let orders = (0..ORDERS)
        .map(|i| {
            json!({"_key": format!("o{i:03}"), "c": format!("p{:03}", i % PEOPLE), "n": i,
                   "team": i % 4})
        })
        .collect();
    let items = (0..ORDERS * 2)
        .map(|i| json!({"_key": format!("i{i:03}"), "o": format!("o{:03}", i % ORDERS), "n": i}))
        .collect();
    let placed = (0..ORDERS)
        .map(|i| {
            json!({"_key": format!("e{i:03}"), "_from": format!("people/p{:03}", i % PEOPLE),
                   "_to": format!("orders/o{i:03}"), "relation_type": "placed"})
        })
        .collect();
    backend.bulk_insert("people", people).unwrap();
    backend.bulk_insert("orders", orders).unwrap();
    backend.bulk_insert("items", items).unwrap();
    backend.bulk_insert("placed", placed).unwrap();
    backend
}

async fn run(backend: &NativeBackend, query: &str, binds: &Value) -> Vec<Value> {
    let binds: HashMap<String, Value> = serde_json::from_value(binds.clone()).unwrap();
    backend
        .query(query, binds)
        .await
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// What the report says of the source `var`: documents read, `join_values`
/// and `lookup`.
async fn read(
    backend: &NativeBackend,
    var: &str,
    query: &str,
    binds: &Value,
) -> (u64, Value, Value) {
    let report = run(backend, &format!("EXPLAIN ANALYZE {query}"), binds).await;
    let sources = report[0]["sources"].as_array().unwrap();
    let source = sources
        .iter()
        .find(|source| source["var"] == json!(var))
        .unwrap_or_else(|| panic!("{query}: no source {var} in {sources:?}"));
    assert_eq!(source["fetches"], json!(1), "{query}: read once");
    (
        source["rows"].as_u64().unwrap(),
        source.get("join_values").cloned().unwrap_or(Value::Null),
        source.get("lookup").cloned().unwrap_or(Value::Null),
    )
}

fn by_c() -> Value {
    json!({"index": "by_c", "field": "c"})
}

#[tokio::test]
async fn a_join_from_few_rows_looks_their_values_up() {
    let backend = seeded().await;
    let one = json!({"c": 1});
    for (query, binds, rows, values) in [
        (
            r#"FOR p IN people FILTER p._key == "p007" FOR o IN orders FILTER o.c == p.k RETURN o.n"#,
            json!({}),
            2,
            one.clone(),
        ),
        (
            r#"FOR p IN people FILTER p._key == "p007" FOR o IN orders FILTER p.k == o.c AND o.n > 9 RETURN o.n"#,
            json!({}),
            1,
            one.clone(),
        ),
        // Ten rows and their twenty orders are thirty reads.
        (
            "FOR p IN people FILTER p.n < 10 FOR o IN orders FILTER o.c == p.k RETURN o.n",
            json!({}),
            20,
            json!({"c": 10}),
        ),
        // Values computed from the row, and conditions on it alone that the
        // store does not decide.
        (
            r#"FOR p IN people FILTER p.n == 7 LET t = CONCAT("p00", p.n) LET k = t FOR o IN orders FILTER o.c == LOWER(k) RETURN o.n"#,
            json!({}),
            2,
            one.clone(),
        ),
        (
            r#"FOR p IN people FILTER LOWER(p.name) == "person 7" FOR o IN orders FILTER o.c == p.k RETURN o.n"#,
            json!({}),
            2,
            one.clone(),
        ),
        (
            r#"FOR p IN people LET low = LOWER(p.name) FILTER p.n > 5 AND (low == "person 7" OR p.n == 8) FOR o IN orders FILTER o.c == p.k RETURN o.n"#,
            json!({}),
            4,
            json!({"c": 2}),
        ),
        // A condition behind the scan, on a variable bound there too.
        (
            r#"FOR p IN people FOR o IN orders LET low = LOWER(p.name) FILTER o.c == p.k AND low == "person 7" RETURN o.n"#,
            json!({}),
            2,
            one.clone(),
        ),
        // Lists the query is given or finds in a row.
        (
            "FOR k IN @keys FOR o IN orders FILTER o.c == k RETURN o.n",
            json!({"keys": ["p007", "p008", "p007"]}),
            4,
            json!({"c": 2}),
        ),
        (
            "LET keys = @keys FOR k IN keys FOR o IN orders FILTER o.c == k RETURN o.n",
            json!({"keys": ["p007"]}),
            2,
            one.clone(),
        ),
        (
            r#"FOR p IN people FILTER p._key == "p007" FOR f IN p.friends FOR o IN orders FILTER o.c == f RETURN o.n"#,
            json!({}),
            4,
            json!({"c": 3}),
        ),
        (
            r#"FOR p IN people FILTER p._key == "p007" FOR o IN orders FILTER o.c IN p.friends RETURN o.n"#,
            json!({}),
            4,
            json!({"c": 3}),
        ),
        (
            r#"FOR p IN people FILTER p._key == "p007" FOR o IN orders FILTER o.c IN [p.k, "p009"] RETURN o.n"#,
            json!({}),
            4,
            json!({"c": 2}),
        ),
        // A value that reads no row at all.
        (
            "FOR o IN orders FILTER o.c == LOWER(@k) RETURN o.n",
            json!({"k": "P007"}),
            2,
            one.clone(),
        ),
        (
            "LET k = LOWER(@k) FOR o IN orders FILTER o.c == k RETURN o.n",
            json!({"k": "P007"}),
            2,
            one.clone(),
        ),
        // Once for all the rows of a subquery that reads the row.
        (
            "FOR p IN people FILTER p.n < 3 LET os = (FOR o IN orders FILTER o.c == p.k RETURN o.n) RETURN os",
            json!({}),
            6,
            json!({"c": 3}),
        ),
        // No row, so no value.
        (
            r#"FOR p IN people FILTER p._key == "none" FOR o IN orders FILTER o.c == p.k RETURN o.n"#,
            json!({}),
            0,
            json!({"c": 0}),
        ),
        // Every pair of rows from two sources.
        (
            r#"FOR p IN people FILTER p.n < 2 FOR q IN people FILTER q.n < 3 AND q.team != p.team FOR o IN orders FILTER o.c == CONCAT("p00", p.n + q.n) RETURN o.n"#,
            json!({}),
            6,
            json!({"c": 3}),
        ),
        // What a search or a traversal found.
        (
            r#"FOR p IN TEXT_SEARCH(people, "lucky", ["note"]) FOR o IN orders FILTER o.c == p.k RETURN o.n"#,
            json!({}),
            2,
            one.clone(),
        ),
        (
            r#"FOR v, e IN 1..1 OUTBOUND "people/p007" placed FOR o IN orders FILTER o.c == SUBSTRING(e._from, 7) AND v.n >= 0 RETURN o.n"#,
            json!({}),
            2,
            one.clone(),
        ),
        // The edge is dropped by its own condition, with its vertex.
        (
            r#"FOR v, e IN 1..1 OUTBOUND "people/p007" placed FILTER e._key != "e007" FOR o IN orders FILTER o.c == CONCAT("p00", v.n - 200) RETURN o.n"#,
            json!({}),
            2,
            one.clone(),
        ),
    ] {
        assert_eq!(
            read(&backend, "o", query, &binds).await,
            (rows, values, by_c()),
            "{query}"
        );
    }
}

/// Each source of a chain is read for the documents of the one before.
#[tokio::test]
async fn a_chain_of_joins_is_looked_up_all_along() {
    let backend = seeded().await;
    for query in [
        r#"FOR p IN people FILTER p._key == "p007" FOR o IN orders FILTER o.c == p.k FOR i IN items FILTER i.o == o._key RETURN i.n"#,
        r#"FOR p IN people FILTER p._key == "p007" LET all = (FOR o IN orders FILTER o.c == p.k FOR i IN items FILTER i.o == o._key RETURN i.n) RETURN all"#,
        r#"FOR p IN people FILTER p._key == "p007" LET os = (FOR o IN orders FILTER o.c == p.k LET is = (FOR i IN items FILTER i.o == o._key RETURN i.n) RETURN is) RETURN os"#,
    ] {
        let none = json!({});
        assert_eq!(
            read(&backend, "o", query, &none).await,
            (2, json!({"c": 1}), by_c()),
            "{query}"
        );
        assert_eq!(
            read(&backend, "i", query, &none).await,
            (4, json!({"o": 2}), json!({"index": "by_o", "field": "o"})),
            "{query}"
        );
    }
}

/// A page is cut before the subqueries that only decorate it are read.
#[tokio::test]
async fn a_subquery_behind_a_limit_is_read_for_the_page() {
    let backend = seeded().await;
    for (query, rows, values) in [
        (
            "FOR p IN people LET os = (FOR o IN orders FILTER o.c == p.k RETURN o.n) SORT p.n DESC LIMIT 3 RETURN {k: p.k, os}",
            6,
            3,
        ),
        (
            "FOR p IN people LET k = LOWER(p.k) LET os = (FOR o IN orders FILTER o.c == k RETURN o.n) SORT p.n DESC LIMIT 1, 2 RETURN {k: p.k, os}",
            4,
            2,
        ),
        (
            "FOR p IN people LET f = DOCUMENT(CONCAT(\"people/\", p.k)) LET os = (FOR o IN orders FILTER o.c == p.k RETURN o.n) SORT p.n DESC LIMIT 2 RETURN {k: f.k, os}",
            4,
            2,
        ),
    ] {
        assert_eq!(
            read(&backend, "o", query, &json!({})).await,
            (rows, json!({"c": values}), by_c()),
            "{query}"
        );
        let page = run(&backend, query, &json!({})).await;
        assert_eq!(page.len(), values, "{query}");
        for row in page {
            let n: u64 = row["k"].as_str().unwrap()[1..].parse().unwrap();
            assert_eq!(row["os"], json!([n, n + 200]), "{query}");
        }
    }
}

/// Without an index the collection is walked once, and only the matching
/// documents are read out of it.
#[tokio::test]
async fn a_join_without_an_index_reads_the_matches_too() {
    let backend = seeded().await;
    for (query, rows, values) in [
        (
            r#"FOR p IN people FILTER p._key == "p007" FOR o IN orders FILTER o.n == p.n RETURN o.n"#,
            1,
            json!({"n": 1}),
        ),
        // Two conditions, both of which narrow it.
        (
            "FOR p IN people FILTER p.n < 4 FOR o IN orders FILTER o.n == p.n AND o.team == p.team RETURN o.n",
            4,
            json!({"n": 4, "team": 4}),
        ),
    ] {
        assert_eq!(
            read(&backend, "o", query, &json!({})).await,
            (rows, values, Value::Null),
            "{query}"
        );
    }
    // One of the two conditions has an index.
    assert_eq!(
        read(
            &backend,
            "o",
            "FOR p IN people FILTER p.n < 4 FOR o IN orders FILTER o.team == p.team AND o.c == p.k RETURN o.n",
            &json!({})
        )
        .await,
        (8, json!({"c": 4, "team": 4}), by_c())
    );
}

#[tokio::test]
async fn edges_are_found_by_their_ends() {
    let backend = seeded().await;
    for (field, query) in [
        (
            "_from",
            "FOR p IN people FILTER p.n < 2 FOR e IN placed FILTER e._from == p._id RETURN e._to",
        ),
        (
            "_to",
            "FOR o IN orders FILTER o.n < 4 FOR e IN placed FILTER e._to == o._id RETURN e._to",
        ),
    ] {
        let (rows, values, lookup) = read(&backend, "e", query, &json!({})).await;
        assert_eq!(rows, 4, "{query}");
        assert_eq!(
            lookup,
            json!({"index": "adjacency", "field": field}),
            "{query}"
        );
        assert_eq!(values.as_object().unwrap().len(), 1, "{query}");
    }
}

/// The rows before the scan are too many, or not known before the query
/// runs, or the condition gives neither values nor bounds.
#[tokio::test]
async fn any_other_join_reads_the_collection() {
    let backend = seeded().await;
    for query in [
        // 51 rows, when 400 orders allow 50.
        "FOR p IN people FILTER p.n < 51 FOR o IN orders FILTER o.c == p.k RETURN o.n",
        r#"FOR p IN people FILTER LOWER(p.k) != "p007" FOR o IN orders FILTER o.c == p.k RETURN o.n"#,
        // Known only once the query runs.
        r#"LET ks = (FOR p IN people FILTER p.n < 2 RETURN p.k) FOR k IN ks FOR o IN orders FILTER o.c == k RETURN o.n"#,
        r#"FOR p IN people FILTER p.n < 2 FOR v IN 1..1 OUTBOUND p._id placed FOR o IN orders FILTER o.c == v.c RETURN o.n"#,
        r#"FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER o.c == DOCUMENT(p._id).k RETURN o.n"#,
        r#"FOR p IN people FILTER p.n < 2 LET d = DOCUMENT(p._id) FOR o IN orders FILTER o.c == d.k RETURN o.n"#,
        // Two sources at once: few values, from 40,000 pairs of rows.
        r#"FOR p IN people FOR q IN people FOR o IN orders FILTER o.c == CONCAT(p.team, q.team) LIMIT 1 RETURN o.n"#,
        // Not an equality that every row has to meet.
        "FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER o.c == p.k OR o.n == 1 RETURN o.n",
        "FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER o.c != p.k RETURN o.n",
        "FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER LOWER(o.c) == p.k RETURN o.n",
        "FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER o.c == CONCAT(p.k, o.x) RETURN o.n",
        "FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER p.k IN o.c RETURN o.n",
        "FOR p IN people FILTER p.n < 2 FOR o IN orders RETURN o.n",
        // A name bound after the scan.
        "FOR o IN orders FOR p IN people FILTER p.n < 2 AND o.c == p.k RETURN o.n",
        // A list is compared element by element, which no lookup does.
        "FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER o.c == p.friends RETURN o.n",
        "FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER o.c == {k: p.k} RETURN o.n",
    ] {
        let report = run(&backend, &format!("EXPLAIN ANALYZE {query}"), &json!({})).await;
        let source = report[0]["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|source| source["var"] == json!("o"))
            .unwrap()
            .clone();
        assert_eq!(source["rows"], json!(ORDERS), "{query}");
        assert_eq!(source.get("join_values"), None, "{query}");
        assert_eq!(source.get("lookup"), None, "{query}");
    }
}

/// Finding the values is no more work than reading the collection: a value
/// a condition reads counts by its size, and 200 long ones are too many. The
/// same condition on ten of them is not.
#[tokio::test]
async fn long_values_are_not_gone_through_twice() {
    let backend = seeded().await;
    let long = json!({"long": "p007 ".repeat(300), "scores": vec![7; 40]});
    for (condition, binds) in [
        (r#"FILTER CONTAINS(p.essay, "none")"#, json!({})),
        (
            r#"LET low = LOWER(p.essay) FILTER low == "none""#,
            json!({}),
        ),
        ("FILTER LENGTH(p.scores) == 1", json!({})),
        ("FILTER CONTAINS(@long, p.k)", json!({"long": long["long"]})),
        (
            "FILTER p.n + 0 IN @scores",
            json!({"scores": long["scores"]}),
        ),
    ] {
        let query = |people: &str| {
            format!(
                "FOR p IN people {people} {condition} FOR o IN orders FILTER o.c == p.k RETURN o.n"
            )
        };
        let (rows, values, _) = read(&backend, "o", &query(""), &binds).await;
        assert_eq!((rows, values), (ORDERS as u64, Value::Null), "{condition}");
        let few = query("FILTER p.n < 10");
        let (rows, values, _) = read(&backend, "o", &few, &binds).await;
        let kept = u64::from(condition.contains('@'));
        assert_eq!(
            (rows, values),
            (kept * 2, json!({ "c": kept })),
            "{condition}"
        );
    }
    // A condition on the documents read next says nothing of the rows here.
    let query = "FOR p IN people FILTER p.n < 45 FOR o IN orders FILTER o.c == p.k AND CONTAINS(@long, o.c) RETURN o.n";
    let (rows, values, _) = read(&backend, "o", query, &json!({"long": long["long"]})).await;
    assert_eq!((rows, values), (90, json!({"c": 45})));
    for (value, read_few) in [
        ("SUBSTRING(p.essay, 0, 4)", 0),
        ("CONCAT(\"p00\", LENGTH(p.scores) - 33)", 2),
    ] {
        let query = |n: usize| {
            format!(
                "FOR p IN people FILTER p.n < {n} FOR o IN orders FILTER o.c == {value} RETURN o.n"
            )
        };
        let (rows, values, _) = read(&backend, "o", &query(200), &json!({})).await;
        assert_eq!((rows, values), (ORDERS as u64, Value::Null), "{value}");
        let (rows, values, _) = read(&backend, "o", &query(10), &json!({})).await;
        assert_eq!((rows, values), (read_few, json!({"c": 1})), "{value}");
    }
}

/// The rows that reach the scan decide, not the documents they came from,
/// and a page is counted after the cut.
#[tokio::test]
async fn the_limit_is_an_eighth_of_the_collection() {
    let backend = seeded().await;
    let query = "FOR p IN people FILTER p.n < 50 FOR o IN orders FILTER o.c == p.k RETURN o.n";
    // Fifty values are looked for, but naming a hundred orders as well is
    // more than fifty reads: the scan finds them.
    assert_eq!(
        read(&backend, "o", query, &json!({})).await,
        (100, json!({"c": 50}), Value::Null)
    );
    // The same 50 rows are few for the 800 items.
    let query = "FOR o IN orders FILTER o.n < 101 FOR i IN items FILTER i.o == o._key RETURN i.n";
    assert_eq!(
        read(&backend, "i", query, &json!({})).await.1,
        Value::Null,
        "101 of 800"
    );
}

/// EXPLAIN names the fields a join can be read by, and the index, without
/// running anything.
#[tokio::test]
async fn explain_shows_what_a_join_can_use() {
    let backend = seeded().await;
    let source = async |query: &str, at: usize| {
        run(&backend, &format!("EXPLAIN {query}"), &json!({})).await[0]["sources"][at].clone()
    };
    let joined = source(
        "FOR p IN people FOR o IN orders FILTER o.c == p.k AND o.n IN p.friends RETURN o",
        1,
    )
    .await;
    assert_eq!(joined["join"], json!(["c", "n"]));
    assert_eq!(joined["lookup"], by_c());
    assert_eq!(joined.get("join_values"), None);
    for (query, at) in [
        (
            "FOR p IN people FOR o IN orders FILTER o.c != p.k RETURN o",
            1,
        ),
        (
            "FOR p IN people FOR o IN orders FILTER o.c == DOCUMENT(p._id).k RETURN o",
            1,
        ),
        ("FOR p IN people FOR o IN orders RETURN o", 1),
        (
            "FOR p IN people FOR o IN orders FILTER o.c == [p.k] RETURN o",
            1,
        ),
        (
            "FOR p IN people FOR o IN orders FILTER o.c == {k: p.k} RETURN o",
            1,
        ),
        (
            "FOR p IN people LET ks = (FOR q IN people FILTER q.n == p.n RETURN q.k) FOR o IN orders FILTER o.c IN ks RETURN o",
            2,
        ),
        (
            "FOR p IN people FOR v IN 1..1 OUTBOUND p._id placed FOR o IN orders FILTER o.c == v.c RETURN o",
            2,
        ),
    ] {
        let plain = source(query, at).await;
        assert_eq!(plain["var"], json!("o"), "{query}");
        assert_eq!(plain.get("join"), None, "{query}");
        assert_eq!(plain.get("lookup"), None, "{query}");
    }
    let listed = source(
        r#"FOR o IN orders FILTER o.c == "p001" OR o.c == "p002" RETURN o"#,
        0,
    )
    .await;
    assert_eq!(listed["lookup"], by_c());
    assert_eq!(listed.get("join"), None);
}

/// `join_values` counts what the documents were read for.
#[tokio::test]
async fn analyze_counts_the_values_of_a_join() {
    let backend = seeded().await;
    for (condition, rows, values) in [
        // Nothing is in what is not a list.
        ("o.c IN p.k", 0, 0),
        ("o.c IN p.none", 0, 0),
        // Of two conditions on a field the shorter list is the one to know.
        (r#"o.c == p.k AND o.c IN [p.k, "p150", "p151"]"#, 4, 2),
        (r#"o.c IN [p.k, "p150", "p151"] AND o.c == p.k"#, 4, 2),
    ] {
        let query =
            format!("FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER {condition} RETURN o.n");
        let (read, counted, _) = read(&backend, "o", &query, &json!({})).await;
        assert_eq!(
            (read, counted),
            (rows, json!({ "c": values })),
            "{condition}"
        );
        assert_eq!(
            run(&backend, &query, &json!({})).await.len() as u64,
            rows,
            "{condition}"
        );
    }
}

/// `EXPLAIN ANALYZE` names the index only when the values were looked up.
#[tokio::test]
async fn analyze_reports_a_list_as_it_was_answered() {
    let backend = seeded().await;
    let query = "FOR o IN orders FILTER o.c IN @keys RETURN o.n";
    let keys = |n: usize| {
        let list: Vec<String> = (0..n).map(|i| format!("p{i:03}")).collect();
        json!({ "keys": list })
    };
    // Three reads a value: 16 values are 48 of the 50 allowed.
    assert_eq!(
        read(&backend, "o", query, &keys(16)).await,
        (32, Value::Null, by_c())
    );
    assert_eq!(
        read(&backend, "o", query, &keys(17)).await,
        (34, Value::Null, Value::Null)
    );
    for binds in [json!({"keys": ["p001", null]}), json!({"keys": "p001"})] {
        assert_eq!(read(&backend, "o", query, &binds).await.2, Value::Null);
    }
}

/// With two indexes to choose from, `EXPLAIN ANALYZE` names the one that was
/// read: the one that names fewer documents.
#[tokio::test]
async fn analyze_names_the_index_that_was_read() {
    let backend = seeded().await;
    backend
        .ensure_index("orders", &index("team"))
        .await
        .unwrap();
    // A hundred orders are of team 3, four of these two people.
    let query = "FOR p IN people FILTER p.n IN @n FOR o IN orders FILTER o.team == 3 AND o.c == p.k RETURN o.n";
    assert_eq!(
        read(&backend, "o", query, &json!({"n": [3, 7]})).await,
        (4, json!({"c": 2}), by_c())
    );
    // Thirty people have sixty orders, more than may be looked up.
    let n: Vec<usize> = (0..30).collect();
    let (rows, values, lookup) = read(&backend, "o", query, &json!({ "n": n })).await;
    assert_eq!((rows, values), (14, json!({"c": 30})));
    assert_eq!(lookup, json!({"index": "by_team", "field": "team"}));
}

/// A write reads what it joins the same way.
#[tokio::test]
async fn a_write_stores_what_its_subquery_looked_up() {
    let backend = seeded().await;
    let write = async |filter: &str, budget: ExecutionBudget| {
        parse_and_execute_backend_with_options(
            &format!(
                "FOR p IN people FILTER p.n < 2 LET os = (FOR o IN orders FILTER {filter} RETURN o.n) UPDATE p._key WITH {{orders: os}} IN people RETURN NEW.orders"
            ),
            &backend,
            &HashMap::new(),
            QueryMode::ReadWrite,
            budget,
        )
        .await
    };
    let few = ExecutionBudget {
        max_source_rows: Some(10),
        ..ExecutionBudget::default()
    };
    let written = write("o.c == p.k", few).await.unwrap();
    assert_eq!(json!(written), json!([[0, 200], [1, 201]]));
    assert!(write("o.c >= p.k", few).await.is_err());
}

/// A join is charged the documents it reads: one that looks up two of 400
/// fits a budget of ten, and one that reads them all does not.
#[tokio::test]
async fn the_row_budget_counts_what_is_read() {
    let backend = seeded().await;
    let budget = ExecutionBudget {
        max_source_rows: Some(10),
        ..ExecutionBudget::default()
    };
    let run = async |query: &str| {
        parse_and_execute_backend_with_options(
            query,
            &backend,
            &HashMap::new(),
            QueryMode::ReadOnly,
            budget,
        )
        .await
    };
    let found = run(
        r#"FOR p IN people FILTER p._key == "p007" FOR o IN orders FILTER o.c == p.k RETURN o.n"#,
    )
    .await;
    assert_eq!(found.unwrap(), [json!(7), json!(207)]);
    let refused = run(
        r#"FOR p IN people FILTER p._key == "p007" FOR o IN orders FILTER o.c >= p.k RETURN o.n"#,
    )
    .await;
    assert!(refused.is_err(), "{refused:?}");
}

/// What was wrong before is wrong still, rows or not.
#[tokio::test]
async fn errors_are_those_of_the_query() {
    let backend = seeded().await;
    for (query, message) in [
        (
            r#"FOR p IN people FILTER p._key == "none" FOR o IN nowhere FILTER o.c == p.k RETURN o"#,
            "nowhere",
        ),
        (
            r#"FOR p IN people FILTER p.n < 2 LET os = (FOR o IN nowhere FILTER o.c == p.k RETURN o) SORT p.n LIMIT 1 RETURN os"#,
            "nowhere",
        ),
        (
            "FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER o.c == p.name + 1 RETURN o",
            "numeric",
        ),
        (
            "FOR p IN people FILTER p.n < 2 LET k = p.name + 1 FOR o IN orders FILTER o.c == k RETURN o",
            "numeric",
        ),
        (
            "FOR p IN people FILTER p.name + 1 == 2 FOR o IN orders FILTER o.c == p.k RETURN o",
            "numeric",
        ),
        (
            "FOR p IN people FILTER p.n < 2 FOR o IN orders FILTER o.c == p.k FILTER p.name + 1 == 2 RETURN o",
            "numeric",
        ),
    ] {
        let error = backend
            .query(query, HashMap::new())
            .await
            .expect_err(query)
            .to_string();
        assert!(error.contains(message), "{query}: {error}");
    }
}
