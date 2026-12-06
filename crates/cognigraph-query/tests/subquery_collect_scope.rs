//! A subquery that reads an outer variable before a `COLLECT` reusing its
//! name is correlated: the read before the `COLLECT` sees the outer value,
//! and after it the name is the group binding. After a `COLLECT` inside a
//! subquery only the group bindings are in scope.

use std::collections::HashMap;

use cognigraph_query::planner::PlanOp;
use cognigraph_query::{InMemoryDataset, ValidationError, parse_and_execute, parse_and_plan};
use serde_json::{Value, json};

fn orders() -> InMemoryDataset {
    InMemoryDataset::new().with_collection(
        "orders",
        vec![
            json!({ "_key": "1", "status": "open", "region": "eu", "qty": 2 }),
            json!({ "_key": "2", "status": "open", "region": "us", "qty": 5 }),
            json!({ "_key": "3", "status": "closed", "region": "apac", "qty": 7 }),
            json!({ "_key": "4", "status": "open", "region": "eu", "qty": 3 }),
        ],
    )
}

fn run(query: &str) -> Vec<Value> {
    parse_and_execute(query, &orders(), &HashMap::new()).unwrap()
}

/// Whether the plan's subquery bound to `name` is correlated.
fn correlated(query: &str, name: &str) -> bool {
    let plan = parse_and_plan(query).unwrap();
    plan.body
        .iter()
        .find_map(|op| match op {
            PlanOp::LetSubquery {
                name: bound,
                correlated,
                ..
            } if bound == name => Some(*correlated),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no subquery bound to {name}"))
}

#[test]
fn a_collect_binding_reusing_an_outer_name_read_before_it() {
    let query = r#"LET s = "open"
        LET r = (FOR o IN orders FILTER o.status == s COLLECT s = o.region RETURN s)
        RETURN r"#;
    assert!(correlated(query, "r"));
    assert_eq!(run(query), [json!(["eu", "us"])]);
}

#[test]
fn an_aggregate_reusing_an_outer_name_read_before_it() {
    let query = r#"LET n = "open"
        LET r = (FOR o IN orders FILTER o.status == n
                 COLLECT region = o.region AGGREGATE n = SUM(o.qty) RETURN { region, n })
        RETURN r"#;
    assert!(correlated(query, "r"));
    assert_eq!(
        run(query),
        [json!([{ "region": "eu", "n": 5.0 }, { "region": "us", "n": 5.0 }])]
    );
}

#[test]
fn an_into_reusing_an_outer_name_read_before_it() {
    let query = r#"LET g = "open"
        LET r = (FOR o IN orders FILTER o.status == g
                 COLLECT region = o.region INTO g = o._key RETURN { region, g })
        RETURN r"#;
    assert!(correlated(query, "r"));
    assert_eq!(
        run(query),
        [json!([{ "region": "eu", "g": ["1", "4"] }, { "region": "us", "g": ["2"] }])]
    );
}

#[test]
fn a_count_reusing_an_outer_name_read_before_it() {
    let query = r#"LET c = "open"
        LET r = (FOR o IN orders FILTER o.status == c
                 COLLECT region = o.region WITH COUNT INTO c RETURN { region, c })
        RETURN r"#;
    assert!(correlated(query, "r"));
    assert_eq!(
        run(query),
        [json!([{ "region": "eu", "c": 2 }, { "region": "us", "c": 1 }])]
    );
}

#[test]
fn a_reused_name_read_only_after_the_collect_is_the_group_binding() {
    for (query, expected) in [
        (
            r#"LET s = "ignored" LET r = (FOR o IN orders COLLECT s = o.region RETURN s) RETURN r"#,
            json!(["eu", "us", "apac"]),
        ),
        (
            r#"LET c = "ignored" LET r = (FOR o IN orders COLLECT WITH COUNT INTO c RETURN c) RETURN r"#,
            json!([4]),
        ),
    ] {
        assert!(!correlated(query, "r"), "{query}");
        assert_eq!(run(query), [expected], "{query}");
    }
}

#[test]
fn an_outer_variable_is_out_of_scope_after_a_collect_in_a_subquery() {
    let query = cognigraph_query::parse_query(
        r#"LET p = "open"
           LET r = (FOR o IN orders COLLECT region = o.region RETURN { region, p })
           RETURN r"#,
    )
    .unwrap();
    assert_eq!(
        cognigraph_query::validate_query(&query),
        Err(ValidationError::UnknownIdentifier("p".into()))
    );
}

#[test]
fn a_reuse_nested_one_level_deeper_correlates_every_enclosing_subquery() {
    let query = r#"LET s = "open"
        LET r = (FOR x IN [1]
                 LET q = (FOR o IN orders FILTER o.status == s COLLECT s = o.region RETURN s)
                 RETURN q)
        RETURN r"#;
    assert!(correlated(query, "r"));
    assert_eq!(run(query), [json!([["eu", "us"]])]);
}

#[test]
fn grouping_expressions_read_the_enclosing_value_of_a_reused_name() {
    for (query, expected) in [
        (
            r#"LET s = "-" LET r = (FOR o IN orders COLLECT s = CONCAT(o.region, s) RETURN s) RETURN r"#,
            json!(["eu-", "us-", "apac-"]),
        ),
        (
            r#"LET k = 10 LET r = (FOR o IN orders
                 COLLECT region = o.region AGGREGATE k = SUM(o.qty * k) RETURN { region, k }) RETURN r"#,
            json!([
                { "region": "eu", "k": 50.0 },
                { "region": "us", "k": 50.0 },
                { "region": "apac", "k": 70.0 }
            ]),
        ),
        (
            r#"LET g = "x" LET r = (FOR o IN orders
                 COLLECT region = o.region INTO g = CONCAT(o._key, g) RETURN g) RETURN r"#,
            json!([["1x", "4x"], ["2x"], ["3x"]]),
        ),
        (
            r#"LET c = "!" LET r = (FOR o IN orders
                 COLLECT region = CONCAT(o.region, c) WITH COUNT INTO c RETURN { region, c }) RETURN r"#,
            json!([
                { "region": "eu!", "c": 2 },
                { "region": "us!", "c": 1 },
                { "region": "apac!", "c": 1 }
            ]),
        ),
    ] {
        assert!(correlated(query, "r"), "{query}");
        assert_eq!(run(query), [expected], "{query}");
    }
}
