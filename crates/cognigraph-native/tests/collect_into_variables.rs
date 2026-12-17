//! A bare `COLLECT … INTO name` captures, per row, the variables the query
//! can name: its `FOR`, `LET` and named traversal variables. The names the
//! parser invents (an inline subquery's result, the edge and path of a
//! traversal that did not name them) are not captured. Native and the
//! in-memory reference engine capture the same names.

use std::collections::{BTreeSet, HashMap};

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    InMemoryDataset, QueryMode, parse_and_execute, parse_and_execute_backend_with_mode,
};
use serde_json::{Value, json};

/// `v/a` links to `v/b` through one `e` edge.
fn graph() -> [(&'static str, Vec<Value>); 2] {
    [
        (
            "v",
            vec![
                json!({"_key": "a", "_id": "v/a"}),
                json!({"_key": "b", "_id": "v/b"}),
            ],
        ),
        (
            "e",
            vec![json!({"_key": "ab", "_id": "e/ab", "_from": "v/a", "_to": "v/b"})],
        ),
    ]
}

fn reference() -> InMemoryDataset {
    let mut dataset = InMemoryDataset::new();
    for (name, rows) in graph() {
        dataset.insert_collection(name, rows);
    }
    dataset
}

async fn native() -> NativeBackend {
    let backend = NativeBackend::new();
    for (name, rows) in graph() {
        let edge = name == "e";
        let kind = if edge {
            CollectionType::Edge
        } else {
            CollectionType::Document
        };
        backend.ensure_collection(name, kind).await.unwrap();
        for mut doc in rows {
            doc.as_object_mut().unwrap().remove("_id");
            if edge {
                backend.create_edge(name, doc).await.unwrap();
            } else {
                backend.create_document(name, doc).await.unwrap();
            }
        }
    }
    backend
}

/// The variable names of every captured row of every group, per engine.
fn names(rows: &[Value]) -> Vec<BTreeSet<String>> {
    rows.iter()
        .flat_map(|group| group.as_array().cloned().unwrap_or_default())
        .map(|row| row.as_object().unwrap().keys().cloned().collect())
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// Each query returns its bare `INTO` variable; the captured rows hold
/// exactly these names.
const CASES: &[(&str, &[&str])] = &[
    (
        "FOR t IN [1] FILTER LENGTH((RETURN t)) > 0 COLLECT k = t INTO members RETURN members",
        &["t"],
    ),
    (
        "FOR t IN [1] FILTER LENGTH((RETURN 5)) > 0 COLLECT k = t INTO members RETURN members",
        &["t"],
    ),
    (
        "FOR t IN [1] LET q = (RETURN t) COLLECT k = t INTO members RETURN members",
        &["q", "t"],
    ),
    (
        "FOR t IN [1] LET q = LENGTH((RETURN t)) COLLECT k = t INTO members RETURN members",
        &["q", "t"],
    ),
    (
        r#"FOR x IN 1..1 OUTBOUND "v/a" e COLLECT k = x._key INTO g RETURN g"#,
        &["x"],
    ),
    (
        r#"FOR x, ed IN 1..1 OUTBOUND "v/a" e COLLECT k = x._key INTO g RETURN g"#,
        &["ed", "x"],
    ),
    (
        r#"FOR x, ed, p IN 1..1 OUTBOUND "v/a" e COLLECT k = x._key INTO g RETURN g"#,
        &["ed", "p", "x"],
    ),
    (
        r#"FOR st IN ["v/a"] FOR x IN 1..1 OUTBOUND st e COLLECT k = x._key INTO g RETURN g"#,
        &["st", "x"],
    ),
    (
        r#"FOR st IN ["v/a"] FOR x, ed, p IN 1..1 OUTBOUND st e COLLECT k = x._key INTO g RETURN g"#,
        &["ed", "p", "st", "x"],
    ),
    (
        r#"FOR st IN ["v/a"] FOR x IN 1..1 OUTBOUND st e FOR y IN 1..1 INBOUND x._id e COLLECT k = y._key INTO g RETURN g"#,
        &["st", "x", "y"],
    ),
];

#[tokio::test]
async fn bare_into_captures_only_the_variables_a_query_names() {
    let reference = reference();
    let backend = native().await;
    for (query, expected) in CASES {
        let expected = set(expected);
        let referenced = parse_and_execute(query, &reference, &HashMap::new())
            .unwrap_or_else(|e| panic!("reference {query}: {e}"));
        let answered = parse_and_execute_backend_with_mode(
            query,
            &backend,
            &HashMap::new(),
            QueryMode::ReadOnly,
        )
        .await
        .unwrap_or_else(|e| panic!("native {query}: {e}"));
        for (engine, rows) in [("reference", &referenced), ("native", &answered)] {
            let captured = names(rows);
            assert!(!captured.is_empty(), "{engine} {query}: no rows");
            for row in captured {
                assert_eq!(row, expected, "{engine} {query}");
            }
        }
    }
}

#[tokio::test]
async fn a_correlated_subquery_does_not_capture_the_outer_invented_names() {
    let reference = reference();
    let backend = native().await;
    let query = "FOR t IN [1] FILTER LENGTH((RETURN t)) > 0 \
                 LET inside = (FOR x IN [2] FILTER t > 0 COLLECT k = x INTO m RETURN m) \
                 RETURN inside";
    let expected = json!([[[{"t": 1, "x": 2}]]]);
    assert_eq!(
        Value::Array(parse_and_execute(query, &reference, &HashMap::new()).unwrap()),
        expected
    );
    assert_eq!(
        Value::Array(
            parse_and_execute_backend_with_mode(
                query,
                &backend,
                &HashMap::new(),
                QueryMode::ReadOnly
            )
            .await
            .unwrap()
        ),
        expected
    );
}

#[tokio::test]
async fn an_into_projection_is_unchanged() {
    let reference = reference();
    let backend = native().await;
    for (query, expected) in [
        (
            "FOR t IN [1, 2] FILTER LENGTH((RETURN t)) > 0 COLLECT k = 1 INTO m = t RETURN m",
            json!([[1, 2]]),
        ),
        (
            r#"FOR x, ed IN 1..1 OUTBOUND "v/a" e COLLECT k = 1 INTO m = [x._key, ed._key] RETURN m"#,
            json!([[["b", "ab"]]]),
        ),
    ] {
        assert_eq!(
            Value::Array(parse_and_execute(query, &reference, &HashMap::new()).unwrap()),
            expected,
            "reference {query}"
        );
        assert_eq!(
            Value::Array(
                parse_and_execute_backend_with_mode(
                    query,
                    &backend,
                    &HashMap::new(),
                    QueryMode::ReadOnly
                )
                .await
                .unwrap()
            ),
            expected,
            "native {query}"
        );
    }
}
