//! The list of an `IN` that is the same for every row is prepared once per
//! query. Two conditions never share one, however alike they are and wherever
//! they are evaluated: a join looks its rows up by a condition of its own.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{ExecutionBudget, QueryMode, parse_and_execute_backend_with_options};
use serde_json::{Value, json};

/// Pairs of lists. `x` of a row of `c` is `a` or `b`: it is in the first list
/// of a pair or in the second.
const PAIRS: [(&str, &str); 7] = [
    ("@a", "@b"),
    ("[\"a\"]", "[\"b\"]"),
    ("first", "second"),
    ("@list[*].name", "@list[*].id"),
    ("all[*].name", "all[*].id"),
    ("@list[*][\"name\"]", "@list[*][\"id\"]"),
    ("@list[*].name", "all[*].id"),
];

const VARIABLES: &str = "LET all = (FOR s IN s RETURN s) \
                         LET first = (FOR s IN s RETURN s.name) \
                         LET second = (FOR s IN s RETURN s.id) ";

async fn store() -> NativeBackend {
    let backend = NativeBackend::new();
    for name in ["c", "o", "s", "out"] {
        let kind = CollectionType::Document;
        backend.ensure_collection(name, kind).await.unwrap();
    }
    let rows = [
        (
            "c",
            json!([{"_key": "1", "x": "a"}, {"_key": "2", "x": "b"}]),
        ),
        (
            "o",
            json!([{"_key": "t", "flag": true}, {"_key": "f", "flag": false}]),
        ),
        ("s", json!([{"_key": "1", "name": "a", "id": "b"}])),
    ];
    for (name, rows) in rows {
        let Value::Array(rows) = rows else {
            unreachable!()
        };
        backend.bulk_insert(name, rows).unwrap();
    }
    backend
}

async fn run(backend: &NativeBackend, query: &str) -> Value {
    let all = json!({"list": [{"name": "a", "id": "b"}], "a": ["a"], "b": ["b"]});
    let mut binds: HashMap<String, Value> = serde_json::from_value(all).unwrap();
    let named = cognigraph_query::parse_query(query).unwrap().bind_vars;
    binds.retain(|name, _| named.contains(name));
    let (mode, budget) = (QueryMode::ReadWrite, ExecutionBudget::unlimited());
    let rows = parse_and_execute_backend_with_options(query, backend, &binds, mode, budget).await;
    Value::Array(rows.unwrap_or_else(|error| panic!("{query}: {error}")))
}

#[tokio::test]
async fn each_condition_of_a_join_has_its_own_list() {
    let backend = store().await;
    for (one, other) in PAIRS {
        let query = format!(
            "FOR d IN c {VARIABLES} \
             LET p = (FOR x IN o FILTER x.flag == (d.x IN {one}) RETURN x._key) \
             LET q = (FOR x IN o FILTER x.flag == (d.x IN {other}) RETURN x._key) \
             LET r = (FOR x IN o FILTER x.flag == (d.x IN {one}) RETURN x._key) \
             RETURN [d.x, p, q, r]"
        );
        let expected = json!([["a", ["t"], ["f"], ["t"]], ["b", ["f"], ["t"], ["f"]]]);
        assert_eq!(run(&backend, &query).await, expected, "{query}");

        let query = format!(
            "FOR d IN c {VARIABLES} \
             FOR x IN o FILTER x.flag == (d.x IN {one}) \
             FOR y IN o FILTER (d.x IN {other}) == y.flag \
             FOR z IN o FILTER z.flag == (d.x NOT IN {one}) \
             RETURN [d.x, x._key, y._key, z._key]"
        );
        let expected = json!([["a", "t", "f", "f"], ["b", "f", "t", "t"]]);
        assert_eq!(run(&backend, &query).await, expected, "{query}");
    }
}

#[tokio::test]
async fn a_mutation_writes_what_its_own_conditions_give() {
    for (one, other) in PAIRS {
        let backend = store().await;
        let query = format!(
            "FOR d IN c {VARIABLES} \
             LET p = (FOR x IN o FILTER x.flag == (d.x IN {one}) RETURN x._key) \
             LET q = (FOR x IN o FILTER x.flag == (d.x IN {other}) RETURN x._key) \
             UPDATE d._key WITH {{ p: p, q: q }} IN c"
        );
        run(&backend, &query).await;
        let stored = run(&backend, "FOR d IN c SORT d._key RETURN [d.p, d.q]").await;
        let expected = json!([[["t"], ["f"]], [["f"], ["t"]]]);
        assert_eq!(stored, expected, "{query}");
    }
}
