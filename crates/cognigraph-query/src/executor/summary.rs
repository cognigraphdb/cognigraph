//! Queries that ask nothing of the documents of a collection but `MIN`,
//! `MAX` and `COUNT` over all of them. A backend may know those from its
//! indexes; then no document is read, and the `COLLECT` makes its one group
//! of the values it is given.

use cognigraph_core::{IndexLookup, Summary};
use serde_json::Value;

use crate::ast::{CollectClause, Expr};
use crate::comparison::var_path;
use crate::planner::{LogicalPlan, PlanOp};

use super::memory::weight;
use super::pipeline::RUNNING_BYTES;
use super::pushdown::ScanPushdown;
use super::run::RunCx;
use super::{Env, ExecutionError};

/// The results of a `COLLECT` by their names: its aggregates as they are
/// written, then the count of `WITH COUNT INTO`.
pub(super) type Asked = Vec<(String, Summary)>;

/// What `plan` asks of the documents that `var` stands for, when it is
/// nothing else: they are its only rows, every condition on them is applied as
/// they are read, and all of them make one group that keeps none.
pub(super) fn asked(plan: &LogicalPlan, var: &str, pushdown: &ScanPushdown) -> Option<Asked> {
    let collect = plan.collect()?;
    let mut sources = 0;
    for op in plan.row_ops() {
        match op {
            PlanOp::For { .. } => sources += 1,
            PlanOp::Filter(_) => {}
            _ => return None,
        }
    }
    if sources != 1
        || !pushdown.all_filters_pushed
        || !collect.bindings.is_empty()
        || collect.into.is_some()
    {
        return None;
    }
    let aggregates = collect.aggregates.iter().map(|aggregate| {
        let summary = summary(&aggregate.function, &aggregate.expr, var)?;
        Some((aggregate.name.clone(), summary))
    });
    let count = collect.count_into.iter();
    aggregates
        .chain(count.map(|name| Some((name.clone(), Summary::Count))))
        .collect()
}

fn summary(function: &str, of: &Expr, var: &str) -> Option<Summary> {
    match function.to_ascii_uppercase().as_str() {
        "MIN" => Some(Summary::Min(var_path(of, var)?)),
        "MAX" => Some(Summary::Max(var_path(of, var)?)),
        // It counts rows, whatever the value is, and these always have one.
        "COUNT" => matches!(
            of,
            Expr::Identifier(_) | Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null
        )
        .then_some(Summary::Count),
        _ => None,
    }
}

/// The group `collect` makes, given its results in the order of [`asked`].
pub(super) fn group(
    collect: &CollectClause,
    values: &[Value],
    cx: &RunCx<'_>,
) -> Result<Env, ExecutionError> {
    let names = collect.aggregates.iter().map(|aggregate| &aggregate.name);
    let names = names.chain(&collect.count_into);
    // As if the values had been met one by one.
    let held = values
        .iter()
        .map(|value| weight(value) - weight(&Value::Null));
    let running = RUNNING_BYTES * collect.aggregates.len() as u64;
    cx.memory.retain(running + held.sum::<u64>())?;
    Ok(names
        .zip(values)
        .map(|(name, value)| (name.clone(), value.clone().into()))
        .collect())
}

/// The names of `asked` with the index each is known from.
pub(super) fn named(asked: Asked, by: Vec<IndexLookup>) -> Vec<(String, IndexLookup)> {
    asked.into_iter().map(|(name, _)| name).zip(by).collect()
}
