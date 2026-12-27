//! Pushdown analysis: what of a plan the backend can apply while it reads a
//! source. Shared by materialization and EXPLAIN.

use crate::ast::{Ends, Expr, LimitClause, MutationClause, SortClause, SortDirection};
use crate::comparison::{PushPredicate, PushValue, as_push_predicate, push_conjuncts, var_path};
use crate::planner::{LogicalPlan, PlanOp, PlanSource};
use cognigraph_core::{PredicateOp, SortOrder};

use super::{BindVars, ExecutionError};

/// What one collection-scan site can delegate to the backend.
#[derive(Debug, Clone)]
pub(super) struct ScanPushdown {
    /// Projection pushdown target, or None for full documents.
    pub fields: Option<Vec<String>>,
    /// Filter conjuncts the backend applies during the scan.
    pub predicates: Vec<PushPredicate>,
    /// True when every same-plan FILTER decomposed entirely into pushed
    /// conjuncts (the engine still re-applies them as a correctness belt).
    pub all_filters_pushed: bool,
    /// LIMIT pushdown (offset + count, resolved at run time): only for a
    /// plan whose body has exactly this one For, with no SORT/COLLECT and no
    /// residual filters.
    pub fetch_limit: Option<LimitClause>,
    /// SORT with a LIMIT, under the conditions of `fetch_limit` but for the
    /// SORT: a backend with an index in this order reads the first rows only.
    pub sorted: Option<(SortOrder, LimitClause)>,
}

/// Analyze pushdown for the For op at `for_index` in `plan.body`.
///
/// Predicates come ONLY from this plan's own filters on its rows: a filter
/// inside a nested subquery that references this var affects the subquery's
/// rows, not this source's — hoisting it here would delete outer rows — and
/// one after a COLLECT reads a group, whatever its name. Projection
/// fields, by contrast, must include every access from nested plans too.
pub(super) fn analyze_scan(plan: &LogicalPlan, for_index: usize, var: &str) -> ScanPushdown {
    let fields = referenced_attributes(plan, var);
    let mut predicates = Vec::new();
    let mut all_filters_pushed = true;
    let mut for_count = 0usize;
    for op in plan.row_ops() {
        match op {
            PlanOp::For { .. } => for_count += 1,
            PlanOp::Filter(filter) if !push_conjuncts(filter, var, &mut predicates) => {
                all_filters_pushed = false;
            }
            _ => {}
        }
    }
    let single_for = for_count == 1 && matches!(&plan.body[for_index], PlanOp::For { .. });
    // Then LIMIT takes the first of the documents the backend finds.
    let limit = plan
        .limit
        .clone()
        .filter(|_| single_for && plan.collect().is_none() && all_filters_pushed);
    let (fetch_limit, sorted) = match &plan.sort {
        None => (limit, None),
        Some(sort) => (None, sort_order(sort, var).zip(limit)),
    };
    ScanPushdown {
        fields,
        predicates,
        all_filters_pushed,
        fetch_limit,
        sorted,
    }
}

/// The order of a SORT over nothing but fields of `var`, in one direction,
/// as the values themselves are ordered: a language has another order.
fn sort_order(sort: &SortClause, var: &str) -> Option<SortOrder> {
    let direction = sort.keys.first()?.direction;
    if sort.collation.is_some() || sort.keys.iter().any(|key| key.direction != direction) {
        return None;
    }
    let paths = sort.keys.iter().map(|key| var_path(&key.expr, var));
    Some(SortOrder {
        paths: paths.collect::<Option<_>>()?,
        descending: direction == SortDirection::Desc,
    })
}

/// A `var._score >= x` (or `> x`) conjunct anywhere in this plan's body
/// filters, pushable as the vector-search threshold: top-K-above-threshold
/// equals filtering top-K, and the engine re-applies the filter anyway
/// (strict `>` fetches the boundary row; the belt drops it).
pub(super) fn vector_threshold(plan: &LogicalPlan, var: &str) -> Option<PushValue> {
    for op in plan.row_ops() {
        if let PlanOp::Filter(filter) = op
            && let Some(value) = threshold_conjunct(filter, var)
        {
            return Some(value);
        }
    }
    None
}

pub(super) fn threshold_conjunct(expr: &Expr, var: &str) -> Option<PushValue> {
    if let Expr::Binary {
        left,
        op: crate::ast::BinaryOp::And,
        right,
    } = expr
    {
        return threshold_conjunct(left, var).or_else(|| threshold_conjunct(right, var));
    }
    let predicate = as_push_predicate(expr, var)?;
    (matches!(predicate.op, PredicateOp::Ge | PredicateOp::Gt)
        && predicate.path == ["_score".to_string()])
    .then_some(predicate.value)
}

/// A `edge_var.confidence >= x` conjunct, pushable as the traversal's
/// min_confidence ONLY for exact depth 1..1: at deeper ranges, pruning
/// during expansion also removes paths THROUGH weak edges, which a
/// post-FILTER does not — different semantics, so no general push. Not with a
/// target either: the search would take another edge than the one filtered.
pub(super) fn traversal_min_confidence(
    plan: &LogicalPlan,
    source: &PlanSource,
) -> Option<PushValue> {
    let PlanSource::Traversal {
        edge_var,
        min_depth: 1,
        max_depth: 1,
        ends: Ends { target: None, .. },
        ..
    } = source
    else {
        return None;
    };
    for op in plan.row_ops() {
        if let PlanOp::Filter(filter) = op
            && let Some(value) = confidence_conjunct(filter, edge_var)
        {
            return Some(value);
        }
    }
    None
}

fn confidence_conjunct(expr: &Expr, edge_var: &str) -> Option<PushValue> {
    if let Expr::Binary {
        left,
        op: crate::ast::BinaryOp::And,
        right,
    } = expr
    {
        return confidence_conjunct(left, edge_var)
            .or_else(|| confidence_conjunct(right, edge_var));
    }
    let predicate = as_push_predicate(expr, edge_var)?;
    (matches!(predicate.op, PredicateOp::Ge) && predicate.path == ["confidence".to_string()])
        .then_some(predicate.value)
}

pub(super) fn resolve_push_number(
    value: &PushValue,
    bind_vars: &BindVars,
) -> Result<Option<f64>, ExecutionError> {
    let value = value
        .resolve(bind_vars)
        .map_err(ExecutionError::BindVariableNotFound)?;
    Ok(value.as_f64())
}

/// The top-level attributes of `var` the plan touches — INCLUDING nested
/// subquery plans (a correlated subquery may read `var.attr`) — or `None`
/// when the whole document is needed.
pub(super) fn referenced_attributes(plan: &LogicalPlan, var: &str) -> Option<Vec<String>> {
    let mut attrs = std::collections::BTreeSet::new();
    let mut whole = false;
    collect_plan_attrs(plan, var, &mut attrs, &mut whole);
    (!whole).then(|| attrs.into_iter().collect())
}

fn collect_plan_attrs(
    plan: &LogicalPlan,
    var: &str,
    attrs: &mut std::collections::BTreeSet<String>,
    whole: &mut bool,
) {
    for op in &plan.body {
        match op {
            PlanOp::For { source, .. } => match source {
                PlanSource::Expression(expr) => collect_attrs(expr, var, attrs, whole),
                PlanSource::VarRef(name) if name == var => *whole = true,
                PlanSource::VectorSearch { vector, .. } => collect_attrs(vector, var, attrs, whole),
                PlanSource::TextSearch { query, fields, .. } => {
                    collect_attrs(query, var, attrs, whole);
                    collect_attrs(fields, var, attrs, whole);
                }
                PlanSource::Traversal { ends, .. } => {
                    ends.exprs()
                        .for_each(|end| collect_attrs(end, var, attrs, whole));
                }
                _ => {}
            },
            PlanOp::Let(let_clause) => collect_attrs(&let_clause.expr, var, attrs, whole),
            PlanOp::LetSubquery { plan, .. } => collect_plan_attrs(plan, var, attrs, whole),
            PlanOp::Filter(filter) => collect_attrs(filter, var, attrs, whole),
            PlanOp::Collect(collect) => {
                collect
                    .exprs()
                    .for_each(|expr| collect_attrs(expr, var, attrs, whole));
                *whole |= collect.captures_rows();
                // `var` ends here: what follows can only mean a group.
                return;
            }
        }
    }
    if let Some(sort) = &plan.sort {
        for key in &sort.keys {
            collect_attrs(&key.expr, var, attrs, whole);
        }
    }
    if let Some(projection) = &plan.projection {
        collect_attrs(projection, var, attrs, whole);
    }
    if let Some(mutation) = &plan.mutation {
        match mutation {
            MutationClause::Insert { doc, .. } => collect_attrs(doc, var, attrs, whole),
            MutationClause::Update { key, with, .. }
            | MutationClause::Replace { key, with, .. } => {
                collect_attrs(key, var, attrs, whole);
                collect_attrs(with, var, attrs, whole);
            }
            MutationClause::Remove { key, .. } => collect_attrs(key, var, attrs, whole),
            MutationClause::Upsert {
                search,
                insert,
                update,
                ..
            } => {
                collect_attrs(search, var, attrs, whole);
                collect_attrs(insert, var, attrs, whole);
                collect_attrs(update, var, attrs, whole);
            }
        }
    }
}

fn collect_attrs(
    expr: &Expr,
    var: &str,
    attrs: &mut std::collections::BTreeSet<String>,
    whole: &mut bool,
) {
    match expr {
        Expr::Identifier(parts) => {
            if parts.first().is_some_and(|root| root == var) {
                match parts.get(1) {
                    Some(attr) => {
                        attrs.insert(attr.clone());
                    }
                    None => *whole = true,
                }
            }
        }
        Expr::Field { base, .. } => collect_attrs(base, var, attrs, whole),
        Expr::Index { base, index: part } | Expr::Expand { base, each: part } => {
            collect_attrs(base, var, attrs, whole);
            collect_attrs(part, var, attrs, whole);
        }
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_attrs(condition, var, attrs, whole);
            collect_attrs(then_branch, var, attrs, whole);
            collect_attrs(else_branch, var, attrs, whole);
        }
        Expr::Array(items) => items
            .iter()
            .for_each(|item| collect_attrs(item, var, attrs, whole)),
        Expr::Object(fields) => fields
            .iter()
            .for_each(|field| collect_attrs(&field.value, var, attrs, whole)),
        Expr::Unary { expr, .. } => collect_attrs(expr, var, attrs, whole),
        Expr::Binary { left, right, .. } => {
            collect_attrs(left, var, attrs, whole);
            collect_attrs(right, var, attrs, whole);
        }
        Expr::FunctionCall { name, args } => match kept_fields(name, args, var) {
            Some(kept) => attrs.extend(kept),
            None => args
                .iter()
                .for_each(|arg| collect_attrs(arg, var, attrs, whole)),
        },
        Expr::Subquery(_) => {
            // Subqueries are pre-planned into PlanOp::LetSubquery; an Expr
            // subquery inside a plan expression cannot occur.
        }
        Expr::BindVar(_)
        | Expr::String(_)
        | Expr::Number(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Current => {}
    }
}

/// The fields `KEEP(var, "a", ["b"])` takes of `var`, when the query names
/// them itself: of the rest of the document it needs nothing.
fn kept_fields(name: &str, args: &[Expr], var: &str) -> Option<Vec<String>> {
    let (Expr::Identifier(parts), names) = args.split_first()? else {
        return None;
    };
    if !name.eq_ignore_ascii_case("KEEP") || parts.len() != 1 || parts[0] != var {
        return None;
    }
    let mut fields = Vec::with_capacity(names.len());
    for name in names {
        let listed = match name {
            Expr::Array(items) => items.as_slice(),
            _ => std::slice::from_ref(name),
        };
        for item in listed {
            let Expr::String(field) = item else {
                return None;
            };
            fields.push(field.clone());
        }
    }
    Some(fields)
}
