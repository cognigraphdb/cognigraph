//! `x IN list` answers the same whichever way the list is written — a bind
//! variable, an array of literals, a subquery held once for the query, a
//! plain variable or a document path — and the same as comparing `x` with
//! each element under `==`, for every kind of value.

use std::collections::HashMap;

use cognigraph_query::{ExecutionError, InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn universe() -> Vec<Value> {
    vec![
        json!("a"),
        json!("A"),
        json!(""),
        json!("7"),
        json!(7),
        json!(7.0),
        json!(7.5),
        json!(0),
        json!(-0.0),
        json!(-3),
        json!(9_007_199_254_740_993_u64),
        json!(9_007_199_254_740_992.0),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(1e300),
        json!(true),
        json!(false),
        json!(null),
        json!({"k": 1}),
        json!({"k": 1.0}),
        json!({"k": [1, {"j": null}]}),
        json!([1, 2]),
        json!([2, 1]),
        json!([]),
        json!({}),
    ]
}

/// Lists to test against: each a subset of the universe, plus edge shapes.
fn lists() -> Vec<Vec<Value>> {
    let all = universe();
    vec![
        vec![],
        all.clone(),
        all.iter().step_by(2).cloned().collect(),
        all.iter().skip(1).step_by(3).cloned().collect(),
        vec![json!(7.0), json!(-0.0), json!({"k": 1})],
        vec![json!(null)],
        vec![json!([1, 2]), json!([])],
    ]
}

fn dataset(list: &[Value]) -> InMemoryDataset {
    let needles = universe()
        .into_iter()
        .enumerate()
        .map(|(i, v)| json!({"i": i, "v": v}))
        .chain([json!({"i": 999})])
        .collect();
    InMemoryDataset::new()
        .with_collection("needles", needles)
        .with_collection("holder", vec![json!({"list": list})])
        .with_collection(
            "items",
            list.iter().map(|v| json!({"v": v})).collect::<Vec<_>>(),
        )
}

fn literal(list: &[Value]) -> String {
    // serde_json writes 7.0 as "7.0" and -0.0 as "-0.0", which CGQL reads
    // back as the same doubles.
    serde_json::to_string(list).unwrap()
}

fn run(query: &str, data: &InMemoryDataset, binds: &HashMap<String, Value>) -> Vec<Value> {
    parse_and_execute(query, data, binds).unwrap_or_else(|e| panic!("{query}: {e:?}"))
}

#[test]
fn every_way_of_writing_the_list_agrees_with_element_equality() {
    for list in lists() {
        let data = dataset(&list);
        let binds = HashMap::from([("list".to_string(), Value::Array(list.clone()))]);
        let reference = run(
            "FOR n IN needles SORT n.i \
             RETURN LENGTH((FOR x IN @list FILTER x == n.v RETURN 1)) > 0",
            &data,
            &binds,
        );
        let only_scalars = list.iter().all(|v| !v.is_array() && !v.is_object());
        let mut forms = vec![
            ("bind variable", "n.v IN @list".to_string()),
            ("plain variable", "n.v IN plain".to_string()),
            ("held subquery", "n.v IN held".to_string()),
            ("document path", "n.v IN h.list".to_string()),
            ("function result", "n.v IN FLATTEN([@list], 1)".to_string()),
        ];
        if only_scalars {
            forms.push(("literal array", format!("n.v IN {}", literal(&list))));
        }
        for (label, test) in forms {
            let query = format!(
                "LET plain = @list \
                 LET held = (FOR it IN items RETURN it.v) \
                 FOR h IN holder FOR n IN needles SORT n.i RETURN {test}"
            );
            assert_eq!(run(&query, &data, &binds), reference, "{label}: {list:?}");
        }
    }
}

#[test]
fn a_list_that_is_not_an_array_contains_nothing() {
    let data = dataset(&[]);
    for value in [json!("abc"), json!({"a": "a"}), json!(null), json!(1)] {
        let binds = HashMap::from([("list".to_string(), value.clone())]);
        for test in [
            "n.v IN @list",
            "n.v IN plain",
            "n.v IN \"a\"",
            "n.v IN null",
        ] {
            let query = format!("LET plain = @list FOR n IN needles RETURN {test}");
            let rows = run(&query, &data, &binds);
            assert!(
                rows.iter().all(|row| row == &json!(false)),
                "{test} with {value}: {rows:?}"
            );
        }
    }
}

#[test]
fn a_missing_bind_variable_is_an_error_not_an_empty_list() {
    let data = dataset(&[]);
    let err = parse_and_execute("RETURN 1 IN @nowhere", &data, &HashMap::new()).unwrap_err();
    assert!(
        matches!(err, ExecutionError::MissingBindVariables(ref name) if name == "nowhere"),
        "{err:?}"
    );
}

#[test]
fn a_literal_array_with_expressions_is_evaluated_per_row() {
    let data = dataset(&[]);
    let rows = run(
        "FOR n IN needles FILTER n.i < 3 SORT n.i RETURN n.v IN [n.v, \"zz\"]",
        &data,
        &HashMap::new(),
    );
    assert_eq!(rows, vec![json!(true); 3]);
}

#[test]
fn a_subquery_held_by_an_inner_query_follows_each_run() {
    // The inner LET does not read `o`, so it is held once per run of the
    // inner query; the IN must see each run's list, here identical, and
    // the outer filter decides which rows reach it.
    let data = InMemoryDataset::new()
        .with_collection("roles", vec![json!({"n": "r1"}), json!({"n": "r2"})])
        .with_collection(
            "users",
            vec![json!({"n": "u1", "r": "r1"}), json!({"n": "u2", "r": "r9"})],
        );
    let rows = run(
        "FOR o IN [\"a\", \"b\"] RETURN (LET l = (FOR r IN roles RETURN r.n) \
         FOR u IN users FILTER u.r IN l RETURN CONCAT(u.n, o))",
        &data,
        &HashMap::new(),
    );
    assert_eq!(rows, vec![json!(["u1a"]), json!(["u1b"])]);
}
