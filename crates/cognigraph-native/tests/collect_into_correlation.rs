//! A bare `COLLECT … INTO` inside a subquery captures the outer variables
//! in scope, so it reads them even when no expression names them: the
//! subquery is correlated and runs per outer row, and a `LET` it would
//! capture is not moved after it. A predicate that accepts every row
//! therefore never changes which variables the capture returns. Native and
//! the in-memory reference engine agree.

use std::collections::HashMap;

use cognigraph_native::NativeBackend;
use cognigraph_query::planner::{LogicalPlan, PlanOp};
use cognigraph_query::{
    InMemoryDataset, QueryMode, parse_and_execute, parse_and_execute_backend_with_mode,
    parse_and_plan,
};
use serde_json::{Value, json};

async fn both(query: &str) -> Value {
    let reference = Value::Array(
        parse_and_execute(query, &InMemoryDataset::new(), &HashMap::new())
            .unwrap_or_else(|e| panic!("reference {query}: {e}")),
    );
    let native = Value::Array(
        parse_and_execute_backend_with_mode(
            query,
            &NativeBackend::new(),
            &HashMap::new(),
            QueryMode::ReadOnly,
        )
        .await
        .unwrap_or_else(|e| panic!("native {query}: {e}")),
    );
    assert_eq!(native, reference, "{query}: engines differ");
    native
}

/// Whether the subquery bound to `name`, at any depth, is correlated.
fn correlated(plan: &LogicalPlan, name: &str) -> Option<bool> {
    plan.body.iter().find_map(|op| match op {
        PlanOp::LetSubquery {
            name: bound,
            correlated,
            ..
        } if bound == name => Some(*correlated),
        PlanOp::LetSubquery { plan, .. } => self::correlated(plan, name),
        _ => None,
    })
}

fn is_correlated(query: &str, name: &str) -> bool {
    correlated(&parse_and_plan(query).unwrap(), name)
        .unwrap_or_else(|| panic!("{query}: no subquery bound to {name}"))
}

/// Each pair is one query without and with a predicate that keeps every
/// row; both must return `expected`.
const EQUIVALENT: &[(&str, &str, &str)] = &[
    (
        "FOR t IN [1, 2] LET inside = (FOR x IN [11] COLLECT k = x INTO members RETURN members) RETURN inside",
        "FOR t IN [1, 2] LET inside = (FOR x IN [11] FILTER t > 0 COLLECT k = x INTO members RETURN members) RETURN inside",
        r#"[[[{"t": 1, "x": 11}]], [[{"t": 2, "x": 11}]]]"#,
    ),
    // A LET at the top level is an outer variable too.
    (
        "LET a = 1 LET inside = (FOR x IN [11] COLLECT k = x INTO m RETURN m) RETURN inside",
        "LET a = 1 LET inside = (FOR x IN [11] FILTER a > 0 COLLECT k = x INTO m RETURN m) RETURN inside",
        r#"[[[{"a": 1, "x": 11}]]]"#,
    ),
    // Two levels down: the outer subquery runs per row because the inner
    // one captures what the outer one sees.
    (
        "FOR t IN [1] LET outer = (FOR u IN [5] LET inner = (FOR x IN [11] COLLECT k = x INTO m RETURN m) RETURN inner) RETURN outer",
        "FOR t IN [1] LET outer = (FOR u IN [5] LET inner = (FOR x IN [11] FILTER t > 0 AND u > 0 COLLECT k = x INTO m RETURN m) RETURN inner) RETURN outer",
        r#"[[[[{"t": 1, "u": 5, "x": 11}]]]]"#,
    ),
    // A group binding may reuse an outer name; the rows captured before it
    // still hold the outer value.
    (
        "FOR t IN [1, 2] LET inside = (FOR x IN [11] COLLECT t = x INTO m RETURN m) RETURN inside",
        "FOR t IN [1, 2] LET inside = (FOR x IN [11] FILTER t > 0 COLLECT t = x INTO m RETURN m) RETURN inside",
        r#"[[[{"t": 1, "x": 11}]], [[{"t": 2, "x": 11}]]]"#,
    ),
    // A LET the subquery captures is not deferred past SORT and LIMIT.
    (
        "FOR t IN [2, 1] LET y = t * 10 LET inside = (FOR x IN [11] COLLECT k = x INTO m RETURN m) SORT LENGTH(inside), t LIMIT 5 RETURN inside",
        "FOR t IN [2, 1] LET y = t * 10 LET inside = (FOR x IN [11] FILTER y > 0 COLLECT k = x INTO m RETURN m) SORT LENGTH(inside), t LIMIT 5 RETURN inside",
        r#"[[[{"t": 1, "x": 11, "y": 10}]], [[{"t": 2, "x": 11, "y": 20}]]]"#,
    ),
    // Nor is the capturing subquery itself moved past a LET written after
    // it, which it would then capture.
    (
        "FOR t IN [2, 1] LET inside = (FOR x IN [11] COLLECT k = x INTO m RETURN m) LET z = t * 3 SORT z LIMIT 5 RETURN inside",
        "FOR t IN [2, 1] LET inside = (FOR x IN [11] FILTER t > 0 COLLECT k = x INTO m RETURN m) LET z = t * 3 SORT z LIMIT 5 RETURN inside",
        r#"[[[{"t": 1, "x": 11}]], [[{"t": 2, "x": 11}]]]"#,
    ),
];

#[tokio::test]
async fn an_accepting_predicate_does_not_change_the_captured_variables() {
    for (plain, filtered, expected) in EQUIVALENT {
        let expected: Value = serde_json::from_str(expected).unwrap();
        assert_eq!(both(plain).await, expected, "{plain}");
        assert_eq!(both(filtered).await, expected, "{filtered}");
    }
}

#[test]
fn a_subquery_with_a_bare_into_is_correlated_when_outer_variables_exist() {
    assert!(is_correlated(EQUIVALENT[0].0, "inside"));
    assert!(is_correlated(EQUIVALENT[1].0, "inside"));
    assert!(is_correlated(EQUIVALENT[2].0, "outer"));
    assert!(is_correlated(EQUIVALENT[2].0, "inner"));
    // Nothing outside to capture: it runs once.
    assert!(!is_correlated(
        "LET inside = (FOR x IN [11] COLLECT k = x INTO m RETURN m) RETURN inside",
        "inside"
    ));
    // An invented name is never captured, so it does not correlate.
    assert!(!is_correlated(
        "FILTER LENGTH((RETURN 1)) > 0 LET inside = (FOR x IN [11] COLLECT k = x INTO m RETURN m) RETURN inside",
        "inside"
    ));
}

#[tokio::test]
async fn an_into_projection_reads_only_what_it_names() {
    let query = "FOR t IN [1, 2] LET inside = (FOR x IN [11] COLLECT k = x INTO m = x RETURN m) RETURN inside";
    assert!(!is_correlated(query, "inside"));
    assert_eq!(both(query).await, json!([[[11]], [[11]]]));
    let query = "FOR t IN [1, 2] LET inside = (FOR x IN [11] COLLECT k = x INTO m = [x, t] RETURN m) RETURN inside";
    assert!(is_correlated(query, "inside"));
    assert_eq!(both(query).await, json!([[[[11, 1]]], [[[11, 2]]]]));
}

#[tokio::test]
async fn a_top_level_bare_into_is_unchanged() {
    assert_eq!(
        both("FOR t IN [1, 2] LET y = t * 10 COLLECT k = 1 INTO m RETURN m").await,
        json!([[{"t": 1, "y": 10}, {"t": 2, "y": 20}]])
    );
}
