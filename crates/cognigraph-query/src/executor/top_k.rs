//! How many of the best hits a `VECTOR_SEARCH` or `TEXT_SEARCH` source reads
//! (its K), the same in both engines. LIMIT is K only when nothing between the
//! search and LIMIT can drop or reorder rows — the conditions of scan LIMIT
//! pushdown, where the only filter allowed is one `_score` threshold: hits
//! come best first, so the K best above a threshold are the K best, filtered.
//! Otherwise K is [`SEARCH_DEFAULT_K`], or the LIMIT's `offset + count` when
//! that is larger. The option `k` of the source replaces all of that: LIMIT
//! then only says how many of the rows that are left the query returns.

use serde_json::Value;

use super::limit::{ResolvedLimit, render_pushdown, resolve_limit};
use super::materialize::threshold_conjunct;
use super::{BindVars, ExecutionError};
use crate::ast::{BinaryOp, Expr};
use crate::comparison::PushValue;
use crate::planner::{LogicalPlan, PlanOp};
use crate::search_options::SearchOptions;

/// Hits a search source reads when its LIMIT cannot be K.
pub const SEARCH_DEFAULT_K: usize = 100;

/// Whether the plan's LIMIT can be the K of the search at `for_index`: it
/// is the plan's only FOR, there is no SORT or COLLECT, and the filters are
/// at most one `var._score >= x` (or `> x`) conjunct.
pub(super) fn limit_is_top_k(plan: &LogicalPlan, for_index: usize, var: &str) -> bool {
    let mut fors = 0usize;
    let mut conjuncts = 0usize;
    for op in &plan.body {
        match op {
            PlanOp::For { .. } => fors += 1,
            PlanOp::Filter(filter) if !threshold_only(filter, var, &mut conjuncts) => {
                return false;
            }
            _ => {}
        }
    }
    fors == 1
        && matches!(plan.body.get(for_index), Some(PlanOp::For { .. }))
        && plan.sort.is_none()
        && plan.collect.is_none()
        && conjuncts <= 1
}

/// True when every AND conjunct of `expr` is a score threshold; counts them.
fn threshold_only(expr: &Expr, var: &str, conjuncts: &mut usize) -> bool {
    if let Expr::Binary {
        left,
        op: BinaryOp::And,
        right,
    } = expr
    {
        return threshold_only(left, var, conjuncts) && threshold_only(right, var, conjuncts);
    }
    *conjuncts += 1;
    threshold_conjunct(expr, var).is_some()
}

/// The K for the search at `for_index`, with bound operands resolved.
pub(super) fn top_k(
    plan: &LogicalPlan,
    for_index: usize,
    var: &str,
    options: &SearchOptions,
    bind_vars: &BindVars,
) -> Result<usize, ExecutionError> {
    let limit = plan
        .limit
        .as_ref()
        .map(|limit| resolve_limit(limit, bind_vars, plan.max_limit))
        .transpose()?
        .map(ResolvedLimit::fetch_len);
    if let Some(k) = options.k(bind_vars)? {
        return Ok(k);
    }
    Ok(match limit {
        Some(len) if limit_is_top_k(plan, for_index, var) => len,
        Some(len) => len.max(SEARCH_DEFAULT_K),
        None => SEARCH_DEFAULT_K,
    })
}

/// EXPLAIN's `limit_pushdown` for the search: the LIMIT when it is K.
pub(super) fn render_limit_pushdown(
    plan: &LogicalPlan,
    for_index: usize,
    var: &str,
    options: &SearchOptions,
) -> Value {
    match &plan.limit {
        Some(limit) if options.k.is_none() && limit_is_top_k(plan, for_index, var) => {
            render_pushdown(limit)
        }
        _ => Value::Null,
    }
}

/// EXPLAIN's `top_k`: a number when it is known before the run, otherwise
/// the expression over bind variables that gives it.
pub(super) fn render_top_k(
    plan: &LogicalPlan,
    for_index: usize,
    var: &str,
    options: &SearchOptions,
) -> Value {
    if let Some(k) = &options.k {
        return render_option(k);
    }
    let Some(limit) = &plan.limit else {
        return Value::from(SEARCH_DEFAULT_K);
    };
    let pushed = render_pushdown(limit);
    if limit_is_top_k(plan, for_index, var) {
        return pushed;
    }
    match pushed.as_u64() {
        Some(len) => Value::from(len.max(SEARCH_DEFAULT_K as u64)),
        None => Value::from(format!(
            "max({SEARCH_DEFAULT_K}, {})",
            pushed.as_str().unwrap_or_default()
        )),
    }
}

/// The value an option has, or the bind variable that gives it.
pub(super) fn render_option(value: &PushValue) -> Value {
    match value {
        PushValue::Literal(value) => value.clone(),
        bound => Value::from(bound.to_string()),
    }
}
