//! `SORT` with a `LIMIT`, and ranges, over an index: the answer of the
//! engine that has none, fewer documents read, and a plan that says so.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionBudget, InMemoryDataset, QueryMode, parse_and_execute,
    parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

/// 600 orders. Their totals fall as the keys rise, ten at a time; some have
/// none, or a text.
fn orders() -> Vec<Value> {
    let total = |n: usize| match n % 50 {
        7 => json!(null),
        8 => json!("unknown"),
        _ => json!(60 - n / 10),
    };
    let order = |n: usize| {
        let mut order = json!({"_key": format!("o{n:03}"), "total": total(n),
            "customer": format!("c{}", n % 12), "at": {"day": n * 37 % 600}, "even": n.is_multiple_of(2)});
        if n % 50 == 9 {
            order.as_object_mut().unwrap().remove("total");
        }
        order
    };
    (0..600).map(order).collect()
}

async fn stores() -> (NativeBackend, InMemoryDataset) {
    let backend = NativeBackend::new();
    for (collection, fields) in [
        ("orders", "total"),
        ("orders", "at.day"),
        ("orders", "customer, total"),
        ("customers", "city"),
    ] {
        let kind = CollectionType::Document;
        backend.ensure_collection(collection, kind).await.unwrap();
        let fields: Vec<&str> = fields.split(", ").collect();
        let index: IndexDef = serde_json::from_value(json!({
            "index_type": "persistent", "fields": fields, "name": fields.join("_"),
        }))
        .unwrap();
        backend.ensure_index(collection, &index).await.unwrap();
    }
    let customers: Vec<Value> = (0..12)
        .map(|n| json!({"_key": format!("c{n}"), "city": format!("t{}", n % 3)}))
        .collect();
    backend.bulk_insert("orders", orders()).unwrap();
    backend.bulk_insert("customers", customers).unwrap();
    // As the backend holds them, with what it adds to a document.
    let mut data = InMemoryDataset::new();
    for collection in ["orders", "customers"] {
        let rows = backend.list_documents(collection, None, None).await;
        data.insert_collection(collection, rows.unwrap());
    }
    (backend, data)
}

fn binds(query: &str) -> HashMap<String, Value> {
    let mut binds = HashMap::from([
        ("low".to_string(), json!(3)),
        ("page".to_string(), json!(4)),
        ("after".to_string(), json!("o100")),
        ("none".to_string(), json!(null)),
    ]);
    binds.retain(|name, _| query.contains(&format!("@{name}")));
    binds
}

async fn plan(backend: &NativeBackend, verb: &str, query: &str) -> Value {
    let query = format!("{verb} {query}");
    let report = backend.query(&query, binds(&query)).await;
    report.unwrap_or_else(|e| panic!("{query}: {e}"))[0].take()
}

/// The queries an index reads in order, with that index and the rows it
/// gives.
const IN_ORDER: &[(&str, &str, &str, usize)] = &[
    (
        "FOR o IN orders SORT o.total LIMIT 5 RETURN o._key",
        "total",
        "ASC",
        5,
    ),
    (
        "FOR o IN orders SORT o.total DESC LIMIT 5 RETURN o",
        "total",
        "DESC",
        5,
    ),
    (
        "FOR o IN orders SORT o.total DESC LIMIT 20, 5 RETURN o",
        "total",
        "DESC",
        25,
    ),
    (
        "FOR o IN orders SORT o.at.day DESC LIMIT @page RETURN o.at",
        "at.day",
        "DESC",
        4,
    ),
    (
        "FOR o IN orders FILTER o.total > @low SORT o.total LIMIT 5 RETURN o",
        "total",
        "ASC",
        5,
    ),
    (
        "FOR o IN orders FILTER o.total <= 7 AND o.total > 2 SORT o.total DESC LIMIT 30 RETURN o",
        "total",
        "DESC",
        30,
    ),
    (
        "FOR o IN orders FILTER o.customer == \"c4\" SORT o.total DESC LIMIT 3 RETURN o",
        "customer_total",
        "DESC",
        3,
    ),
    (
        "FOR o IN orders SORT o.customer, o.total LIMIT 3 RETURN o",
        "customer_total",
        "ASC",
        3,
    ),
    (
        "FOR o IN orders FILTER o._key > @after SORT o._key LIMIT 10 RETURN o._key",
        "primary",
        "ASC",
        10,
    ),
    (
        "FOR o IN orders SORT o._key DESC LIMIT 2 RETURN o",
        "primary",
        "DESC",
        2,
    ),
    // Half of them pass a filter no index answers.
    (
        "FOR o IN orders FILTER o.even == true SORT o.total DESC LIMIT 5 RETURN o",
        "total",
        "DESC",
        5,
    ),
    // What is worked out from the rows left does not matter.
    (
        "FOR o IN orders LET twice = o.at.day * 2 SORT o.total LIMIT 5 RETURN DISTINCT twice",
        "total",
        "ASC",
        5,
    ),
    (
        "FOR o IN orders SORT o.total DESC LIMIT 2 RETURN { o, of: (FOR c IN [1] RETURN o._key) }",
        "total",
        "DESC",
        2,
    ),
];

#[tokio::test]
async fn a_sort_with_a_limit_reads_the_first_rows_of_an_index() {
    let (backend, data) = stores().await;
    for &(query, index, order, rows) in IN_ORDER {
        let expected = parse_and_execute(query, &data, &binds(query)).unwrap();
        let found = backend.query(query, binds(query)).await.unwrap();
        assert_eq!(found, expected, "{query}");
        let analyzed = plan(&backend, "EXPLAIN ANALYZE", query).await;
        assert_eq!(analyzed["sources"][0]["rows"], rows, "{query}");
        for source in [
            &analyzed["sources"][0],
            &plan(&backend, "EXPLAIN", query).await["sources"][0],
        ] {
            assert_eq!(source["lookup"]["index"], index, "{query}");
            assert_eq!(source["lookup"]["order"], order, "{query}");
        }
    }
}

#[tokio::test]
async fn a_sort_no_index_has_the_order_of_reads_what_it_did() {
    let (backend, data) = stores().await;
    for query in [
        // No limit, or none on the rows of the sort.
        "FOR o IN orders SORT o.total RETURN o",
        "FOR o IN orders SORT o.total COLLECT t = o.total INTO g LIMIT 3 RETURN t",
        "FOR o IN orders COLLECT total = o.total SORT total LIMIT 3 RETURN total",
        // The name of a document, given to a group.
        "FOR o IN orders COLLECT o = { total: o.at.day } SORT o.total DESC LIMIT 3 RETURN o",
        // Text of another language has another order.
        "FOR o IN orders SORT o.total COLLATE \"de\" LIMIT 3 RETURN o",
        "FOR o IN orders SORT o.customer, o.total DESC LIMIT 3 RETURN o",
        "FOR o IN orders SORT o.total, o.at.day LIMIT 3 RETURN o",
        "FOR o IN orders SORT o.total * 2 LIMIT 3 RETURN o",
        "FOR o IN orders SORT o.at LIMIT 3 RETURN o",
        "FOR o IN orders SORT o.even LIMIT 3 RETURN o",
        "FOR o IN orders LET t = o.total SORT t LIMIT 3 RETURN o",
        // Rows are left out after they are read.
        "FOR o IN orders FILTER o.total * 2 > 9 SORT o.total LIMIT 3 RETURN o",
        "FOR o IN orders FOR c IN customers FILTER c._key == o.customer SORT o.total LIMIT 3 RETURN c",
        "FOR o IN orders FOR n IN [1, 2] SORT o.total LIMIT 3 RETURN [o, n]",
    ] {
        let expected = parse_and_execute(query, &data, &binds(query));
        let found = backend.query(query, binds(query)).await;
        let Ok(expected) = expected else {
            assert!(found.is_err(), "{query}");
            continue;
        };
        assert_eq!(found.unwrap(), expected, "{query}");
        for verb in ["EXPLAIN", "EXPLAIN ANALYZE"] {
            let source = &plan(&backend, verb, query).await["sources"][0];
            assert_eq!(source["lookup"].get("order"), None, "{verb} {query}");
        }
    }
}

/// A sort of an equality with few rows is quicker than looking for them in
/// the order of another index, and EXPLAIN ANALYZE says what was done.
#[tokio::test]
async fn few_rows_are_read_by_their_index_and_sorted() {
    let (backend, data) = stores().await;
    let query =
        "FOR o IN orders FILTER o._key IN [\"o300\", \"o200\"] SORT o.total LIMIT 1 RETURN o";
    let expected = parse_and_execute(query, &data, &HashMap::new()).unwrap();
    assert_eq!(
        backend.query(query, HashMap::new()).await.unwrap(),
        expected
    );
    let analyzed = plan(&backend, "EXPLAIN ANALYZE", query).await;
    let source = &analyzed["sources"][0];
    assert_eq!(
        source["lookup"],
        json!({"index": "primary", "field": "_key"})
    );
    assert_eq!(source["rows"], 2);
    // Nor does EXPLAIN promise the order when it cannot tell.
    let planned = plan(&backend, "EXPLAIN", query).await;
    let primary = json!({"index": "primary", "field": "_key"});
    assert_eq!(planned["sources"][0]["lookup"], primary);
    // More rows than an index is read for.
    let query = "FOR o IN orders SORT o.total LIMIT 400 RETURN o._key";
    let expected = parse_and_execute(query, &data, &HashMap::new()).unwrap();
    assert_eq!(
        backend.query(query, HashMap::new()).await.unwrap(),
        expected
    );
    let analyzed = plan(&backend, "EXPLAIN ANALYZE", query).await;
    assert_eq!(analyzed["sources"][0].get("lookup"), None);
    assert_eq!(analyzed["sources"][0]["rows"], 600);
}

#[tokio::test]
async fn a_range_is_looked_up_and_named() {
    let (backend, data) = stores().await;
    for (query, index, rows) in [
        ("FOR o IN orders FILTER o.total >= 58 RETURN o", "total", 27),
        ("FOR o IN orders FILTER 58 <= o.total RETURN o", "total", 27),
        (
            "FOR o IN orders FILTER o.at.day > 590 AND o.at.day < 595 RETURN o",
            "at.day",
            4,
        ),
        (
            "FOR o IN orders FILTER o.customer == \"c3\" AND o.total < @low RETURN o",
            "customer_total",
            1,
        ),
        (
            "FOR o IN orders FILTER o._key < \"o005\" RETURN o",
            "primary",
            5,
        ),
        // A comparison with null keeps no row; a scan finds that out.
        ("FOR o IN orders FILTER o.total > @none RETURN o", "", 0),
        ("FOR o IN orders FILTER o.total > 10 RETURN o", "", 470),
    ] {
        let expected = parse_and_execute(query, &data, &binds(query)).unwrap();
        assert_eq!(expected.len(), rows, "{query}");
        let found = backend.query(query, binds(query)).await.unwrap();
        assert_eq!(found, expected, "{query}");
        let analyzed = plan(&backend, "EXPLAIN ANALYZE", query).await;
        let source = &analyzed["sources"][0];
        let used = source["lookup"]["index"].as_str().unwrap_or_default();
        assert_eq!(used, index, "{query}");
        assert_eq!(source["lookup"].get("order"), None, "{query}");
        assert_eq!(source["rows"], rows, "{query}");
    }
    // Before the values are known, the index that has the order.
    for (query, index, field) in [
        (
            "FOR o IN orders FILTER o.total > @low RETURN o",
            "total",
            "total",
        ),
        (
            "FOR o IN orders FILTER o._key < \"a\" RETURN o",
            "primary",
            "_key",
        ),
        (
            "FOR o IN orders FILTER o.customer == \"c3\" AND o.total < 3 RETURN o",
            "customer_total",
            "customer, total",
        ),
    ] {
        let source = &plan(&backend, "EXPLAIN", query).await["sources"][0];
        assert_eq!(
            source["lookup"],
            json!({"index": index, "field": field}),
            "{query}"
        );
    }
    for query in [
        "FOR o IN orders FILTER o.total > null RETURN o",
        "FOR o IN orders FILTER o.total > [1] RETURN o",
        "FOR o IN orders FILTER o.even > 1 RETURN o",
        "FOR o IN orders FILTER o.total != 1 RETURN o",
    ] {
        let source = &plan(&backend, "EXPLAIN", query).await["sources"][0];
        assert_eq!(source.get("lookup"), None, "{query}");
    }
}

/// What a query may read counts the rows it reads.
#[tokio::test]
async fn the_row_budget_counts_the_rows_read() {
    let (backend, _) = stores().await;
    let run = |query: &'static str, max| {
        let budget = ExecutionBudget {
            max_source_rows: Some(max),
            ..ExecutionBudget::unlimited()
        };
        let backend = &backend;
        async move {
            let (binds, mode) = (HashMap::new(), QueryMode::ReadOnly);
            parse_and_execute_backend_with_options(query, backend, &binds, mode, budget).await
        }
    };
    let five = "FOR o IN orders SORT o.total LIMIT 5 RETURN o._key";
    assert_eq!(run(five, 5).await.unwrap().len(), 5);
    assert!(run(five, 4).await.is_err());
    // Without an index for it, the same query reads the collection.
    assert!(
        run("FOR o IN orders SORT o.even LIMIT 5 RETURN o", 5)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_change_of_the_first_rows_changes_those_rows() {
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
    let last = "FOR o IN orders SORT o.at.day DESC LIMIT 2 RETURN o.at.day";
    assert_eq!(run(last).await, [599, 598]);
    run("FOR o IN orders FILTER o.at.day >= 598 UPDATE o._key WITH { at: { day: 0 - o.at.day } } IN orders").await;
    assert_eq!(run(last).await, [597, 596]);
    run("FOR o IN orders FILTER o.at.day > 596 REMOVE o._key IN orders").await;
    assert_eq!(run(last).await, [596, 595]);
    run("INSERT { _key: \"new\", at: { day: 1000 } } INTO orders").await;
    assert_eq!(run(last).await, [1000, 596]);
    let first = "FOR o IN orders SORT o.at.day LIMIT 2 RETURN o.at.day";
    assert_eq!(run(first).await, [-599, -598]);
}

/// In a subquery it is read once for all the rows around it, and right for
/// each of them.
#[tokio::test]
async fn a_subquery_reads_in_order_too() {
    let (backend, data) = stores().await;
    for (query, order) in [
        (
            "FOR n IN [1, 2] LET top = (FOR o IN orders SORT o.total DESC LIMIT 2 RETURN o._key) RETURN [n, top]",
            Some("DESC"),
        ),
        (
            "FOR n IN [1, 2] LET top = (FOR o IN orders SORT o.total DESC LIMIT 2 RETURN [n, o._key]) RETURN top",
            Some("DESC"),
        ),
        // Each city has other rows to put in order.
        (
            "FOR c IN customers LET top = (FOR o IN orders FILTER o.customer == c._key SORT o.total DESC LIMIT 2 RETURN o._key) RETURN [c._key, top]",
            None,
        ),
    ] {
        let expected = parse_and_execute(query, &data, &HashMap::new()).unwrap();
        assert_eq!(
            backend.query(query, HashMap::new()).await.unwrap(),
            expected,
            "{query}"
        );
        for verb in ["EXPLAIN", "EXPLAIN ANALYZE"] {
            let report = plan(&backend, verb, query).await;
            let source = &report["sources"][1];
            assert_eq!(source["collection"], "orders");
            assert_eq!(source["lookup"]["order"].as_str(), order, "{verb} {query}");
        }
    }
}
