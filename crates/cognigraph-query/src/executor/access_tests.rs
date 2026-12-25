//! When an expansion looks at the clock.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Instant;

use serde_json::{Value, json};

use super::super::{Deadline, Env, ExecutionError};
use super::*;

/// The value `query` returns, when the time is over already.
fn too_late(query: &str, list: Value) -> Result<Value, ExecutionError> {
    let deadline = Deadline {
        at: Some(Instant::now()),
        cancellation: None,
    };
    let bind_vars = HashMap::from([("list".to_string(), list)]);
    let ctx = EvalCtx {
        bind_vars: &bind_vars,
        now: &OnceLock::new(),
        documents: None,
        memory: None,
        lists: None,
        provisional: None,
        deadline: &deadline,
        within: None,
    };
    let query = crate::parse_query(query).unwrap();
    eval_node(&query.return_expr.unwrap(), &Env::new(), &ctx)
}

fn stops(query: &str, list: Value) -> bool {
    match too_late(query, list) {
        Ok(_) => false,
        Err(ExecutionError::TimeBudgetExceeded) => true,
        Err(error) => panic!("{query}: {error}"),
    }
}

#[test]
fn a_long_list_looks_at_the_clock_as_it_goes() {
    assert!(!stops("RETURN @list[*]", json!(vec![1; 1024])));
    assert!(stops("RETURN @list[*]", json!(vec![1; 1025])));
}

#[test]
fn what_every_element_repeats_looks_at_it_each_time() {
    let list = || json!([[1, 2]]);
    assert!(!stops("RETURN @list[*][0]", list()));
    assert!(!stops("RETURN @list[*].a[\"b\"]", list()));
    assert!(stops("RETURN @list[*][*]", list()));
    // Neither repeats anything.
    assert!(!stops("RETURN @list[*][*]", json!([[]])));
    assert!(!stops("RETURN @list[LENGTH(@list[*])]", list()));
    assert!(!stops("RETURN @list[*][LENGTH([1])]", list()));
}
