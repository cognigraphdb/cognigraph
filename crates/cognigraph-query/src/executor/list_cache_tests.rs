//! The prepared list of an `IN` is kept under the address of its expression.
//! Were a copy evaluated instead, its address could be given to the copy of
//! another list. Whether that happens is up to the allocator, so these look at
//! the addresses: each one lies in the plan.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::super::materialize::materialize_memory;
use super::super::run::{RunCx, run_plan};
use super::super::{Deadline, Env, ExecutionBudget, InMemoryDataset};
use crate::ast::{BinaryOp, Expr};
use crate::planner::{LogicalPlan, PlanOp, PlanSource, parse_and_plan};

/// The addresses of all lists in `expr`.
fn lists_in(expr: &Expr, found: &mut HashSet<usize>) {
    match expr {
        Expr::Binary { left, op, right } => {
            if *op == BinaryOp::In {
                found.insert(right.as_ref() as *const Expr as usize);
            }
            lists_in(left, found);
            lists_in(right, found);
        }
        Expr::Unary { expr, .. } => lists_in(expr, found),
        Expr::Array(items) => items.iter().for_each(|item| lists_in(item, found)),
        Expr::Object(fields) => fields.iter().for_each(|f| lists_in(&f.value, found)),
        Expr::FunctionCall { args, .. } => args.iter().for_each(|arg| lists_in(arg, found)),
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => [condition, then_branch, else_branch]
            .into_iter()
            .for_each(|part| lists_in(part, found)),
        _ => {}
    }
}

fn lists_of(plan: &LogicalPlan, found: &mut HashSet<usize>) {
    for op in &plan.body {
        match op {
            PlanOp::For {
                source: PlanSource::Expression(expr),
                ..
            }
            | PlanOp::Filter(expr) => lists_in(expr, found),
            PlanOp::For { .. } => {}
            PlanOp::Let(clause) => lists_in(&clause.expr, found),
            PlanOp::LetSubquery { plan, .. } => lists_of(plan, found),
            PlanOp::Collect(clause) => clause.exprs().for_each(|expr| lists_in(expr, found)),
        }
    }
    let sort = plan.sort.iter().flat_map(|sort| &sort.keys);
    sort.for_each(|field| lists_in(&field.expr, found));
    let projection = plan.projection.iter();
    projection.for_each(|expr| lists_in(expr, found));
}

/// Runs `query`, whose every `IN` has a list that is prepared.
fn check(query: &str) {
    let data = InMemoryDataset::new()
        .with_collection("c", vec![json!({"x": "a"}), json!({"x": "b"})])
        .with_collection("o", vec![json!({"flag": true}), json!({"flag": false})]);
    let mut bind_vars: HashMap<String, Value> =
        HashMap::from([("a".into(), json!(["a"])), ("b".into(), json!(["b"]))]);
    let plan = parse_and_plan(query).unwrap();
    bind_vars.retain(|name, _| plan.bind_vars.contains(name));
    let cx = RunCx::new(&bind_vars, Deadline::none(), &ExecutionBudget::unlimited());
    let mut sites = materialize_memory(&plan, &data, &cx).unwrap();
    run_plan(&plan, Env::new(), &mut sites, &mut 0, &cx, true).unwrap();

    let prepared: HashSet<usize> = cx.lists.lists.lock().unwrap().keys().copied().collect();
    let mut of_the_plan = HashSet::new();
    lists_of(&plan, &mut of_the_plan);
    assert!(!of_the_plan.is_empty(), "{query}");
    assert_eq!(prepared, of_the_plan, "{query}");
}

#[test]
fn a_join_prepares_the_lists_of_the_plan() {
    check("FOR d IN c FOR x IN o FILTER x.flag == (d.x IN @a) RETURN x");
    check("FOR d IN c FOR x IN o FILTER (d.x NOT IN @a) == x.flag RETURN x");
    check(
        "FOR d IN c FOR x IN o FILTER x.flag == (d.x IN @a) \
         FOR y IN o FILTER y.flag == (d.x IN @b) RETURN [x, y]",
    );
}

#[test]
fn a_subquery_prepares_the_lists_of_the_plan() {
    check(
        "FOR d IN c \
         LET p = (FOR x IN o FILTER x.flag == (d.x IN @a) RETURN x) \
         LET q = (FOR x IN o FILTER x.flag == (d.x IN [\"b\"]) RETURN x) \
         RETURN [p, q]",
    );
}

#[test]
fn every_clause_prepares_the_lists_of_the_plan() {
    check("FOR d IN c FILTER d.x IN @a RETURN d");
    check("FOR d IN c LET p = d.x IN @a LET q = d.x IN @b FILTER p OR q RETURN [p, q]");
    check("FOR d IN c FOR p IN [d.x IN @a, d.x IN @b] RETURN p");
    check("FOR d IN c SORT d.x IN @a, d.x IN @b DESC RETURN d");
    check("FOR d IN c SORT d.x LIMIT 1 RETURN [d.x IN @a, d.x NOT IN @b]");
    check(
        "FOR d IN c COLLECT p = d.x IN @a AGGREGATE n = MAX(d.x IN @b) \
         INTO g = (d.x IN [\"a\"]) RETURN [p, n, g]",
    );
}
