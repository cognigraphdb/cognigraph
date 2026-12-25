//! The values a joined scan has to be read for.
//!
//! Sources are read in the order they are written, so when a collection is
//! about to be read the rows it will be joined to are there. A condition of
//! the query such as `o.customer == c._key` then lets through only documents
//! that hold one of the values those rows give, and is handed to the store
//! as if the query had listed them: `o.customer IN [..]`. The store looks
//! them up in an index or tests each document in place; either way the
//! others are not copied out of it.
//!
//! The list only has to hold every value a row can bring, never exactly
//! those: the `FILTER` it came from still runs. So whatever cannot be told
//! before the query runs, or would take more work than reading the
//! collection, leaves the condition to the query.

use std::collections::BTreeSet;

use crate::ast::{BinaryOp, Expr, LetClause, is_synthetic_var};
use crate::comparison::{as_push_predicate, push_value, var_path};
use crate::planner::{LogicalPlan, PlanOp, PlanSource, expr_reads_into};

use super::resolve::expr_reads;
use super::run::{count_op_sites, deferred_split};
use super::traversal::is_correlated_start;

/// What a scan can be narrowed by is found by walking back from it: over the
/// ops of its own body, then over those before the subquery it stands in.
#[derive(Clone, Copy)]
pub(super) struct Scope<'p, 's> {
    pub plan: &'p LogicalPlan,
    /// The ops from here run before the one that stands in the scope.
    from: usize,
    at: usize,
    /// The site of the first source in the body.
    first_site: usize,
    before: Before,
    outer: Option<&'s Scope<'p, 's>>,
}

/// What there is of the rows that reach the first op of a scope.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Before {
    /// Nothing: the body starts there, for each row around it.
    Start,
    /// The rows: a part of the body moved past `LIMIT` is read for those
    /// that are left.
    Standing,
    /// Groups, which a `COLLECT` makes when the query runs.
    Groups,
}

impl<'p, 's> Scope<'p, 's> {
    pub fn at(
        plan: &'p LogicalPlan,
        at: usize,
        first_site: usize,
        outer: Option<&'s Scope<'p, 's>>,
    ) -> Self {
        let split = deferred_split(plan);
        let (from, before) = if outer.is_none() && at >= split && split < plan.body.len() {
            (split, Before::Standing)
        } else {
            match plan.groups_from() {
                Some(from) if at >= from => (from, Before::Groups),
                _ => (0, Before::Start),
            }
        };
        Self {
            plan,
            from,
            at,
            first_site,
            before,
            outer,
        }
    }
}

/// A condition that lets through only documents with certain values.
pub(super) struct JoinKey<'p> {
    pub path: Vec<String>,
    /// The value each row compares `path` with, or the list of them.
    pub value: &'p Expr,
    pub listed: bool,
    pub steps: Vec<Step<'p>>,
}

/// What produces the rows that reach a scan, for the variables that matter.
pub(super) enum Step<'p> {
    /// Each row of a source that has been read.
    Read {
        site: usize,
        names: Vec<String>,
    },
    /// Each row that exists where the scope starts.
    Standing {
        names: Vec<String>,
    },
    /// Each element of a list.
    Each {
        var: &'p str,
        list: Elements<'p>,
    },
    Let(&'p LetClause),
    /// Rows that fail one of these go no further.
    Keep(Vec<&'p Expr>),
}

pub(super) enum Elements<'p> {
    Of(&'p str),
    In(&'p Expr),
}

/// The conditions on `var`, the source at `scope`, that the rows before it
/// decide. Conditions with constants are not among them: the store has
/// those already.
pub(super) fn join_keys<'p>(var: &str, scope: &Scope<'p, '_>) -> Vec<JoinKey<'p>> {
    filters(scope.plan.row_ops().iter())
        .filter_map(|condition| {
            let (path, value, listed) = compared(condition, var)?;
            let steps = steps_to(value, scope)?;
            Some(JoinKey {
                path,
                value,
                listed,
                steps,
            })
        })
        .collect()
}

/// The paths of `var` that rows read before it can narrow, for EXPLAIN.
pub(super) fn join_paths(var: &str, scope: &Scope<'_, '_>) -> Vec<Vec<String>> {
    let paths: BTreeSet<_> = join_keys(var, scope).into_iter().map(|k| k.path).collect();
    paths.into_iter().collect()
}

/// The conjuncts of every `FILTER` among `ops`.
fn filters<'p>(ops: impl Iterator<Item = &'p PlanOp>) -> impl Iterator<Item = &'p Expr> {
    ops.filter_map(|op| match op {
        PlanOp::Filter(filter) => Some(conjuncts(filter)),
        _ => None,
    })
    .flatten()
}

fn conjuncts(filter: &Expr) -> Vec<&Expr> {
    let mut found = Vec::new();
    let mut left = vec![filter];
    while let Some(expr) = left.pop() {
        match expr {
            Expr::Binary {
                left: first,
                op: BinaryOp::And,
                right: second,
            } => left.extend([second.as_ref(), first.as_ref()]),
            condition => found.push(condition),
        }
    }
    found
}

/// `var.path == value`, either way round, or `var.path IN value`.
fn compared<'p>(condition: &'p Expr, var: &str) -> Option<(Vec<String>, &'p Expr, bool)> {
    let Expr::Binary { left, op, right } = condition else {
        return None;
    };
    if as_push_predicate(condition, var).is_some() {
        return None;
    }
    // A list or an object is compared element by element, which neither an
    // index nor a hashed list does.
    let single = |value: &'p Expr| {
        !matches!(
            value,
            Expr::Array(_) | Expr::Object(_) | Expr::Expand { .. }
        )
    };
    match op {
        BinaryOp::Eq => var_path(left, var)
            .map(|path| (path, right.as_ref()))
            .or_else(|| var_path(right, var).map(|path| (path, left.as_ref())))
            .filter(|(_, value)| single(value))
            .map(|(path, value)| (path, value, false)),
        // Nothing is in what is written as a single value.
        BinaryOp::In => var_path(left, var)
            .filter(|_| push_value(right).is_none())
            .map(|path| (path, right.as_ref(), true)),
        _ => None,
    }
}

/// Whether the store applied `condition` when it read a source of `plan`.
fn applied_by_store(condition: &Expr, plan: &LogicalPlan) -> bool {
    plan.row_ops().iter().any(|op| {
        matches!(op, PlanOp::For { var, source: PlanSource::CollectionScan { .. } }
            if as_push_predicate(condition, var).is_some())
    })
}

/// The variables `expr` reads, or `None` when it also reads documents the
/// query looks up as it runs.
fn reads(expr: &Expr) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    expr_reads_into(expr, &mut names);
    (expr_reads(expr) == 0).then_some(names)
}

/// The step an op makes that brings no rows of its own.
fn kept_or_bound<'p>(op: &'p PlanOp, plan: &LogicalPlan) -> Option<Step<'p>> {
    match op {
        PlanOp::Let(clause) => Some(Step::Let(clause)),
        PlanOp::Filter(filter) => {
            let conditions = conjuncts(filter)
                .into_iter()
                .filter(|condition| !applied_by_store(condition, plan))
                .collect();
            Some(Step::Keep(conditions))
        }
        PlanOp::For { .. } | PlanOp::LetSubquery { .. } | PlanOp::Collect(_) => None,
    }
}

/// What to go through, in order, for every value `value` takes at the scan
/// that stands at `scope`, or `None` when that is not known before the query
/// runs.
fn steps_to<'p>(value: &Expr, scope: &Scope<'p, '_>) -> Option<Vec<Step<'p>>> {
    let wanted = reads(value)?;
    // From the last op on the rows of the body back to the start of the
    // outermost one. A document joined to a row that fails a later condition
    // of the same body is dropped with it.
    let mut steps: Vec<Step<'p>> = scope.plan.row_ops()[scope.at + 1..]
        .iter()
        .rev()
        .filter_map(|op| kept_or_bound(op, scope.plan))
        .collect();
    let mut needed = wanted.clone();
    let mut next = Some(scope);
    while let Some(scope) = next {
        let body = &scope.plan.body;
        let mut site =
            scope.first_site + body[..scope.at].iter().map(count_op_sites).sum::<usize>();
        for op in body[scope.from..scope.at].iter().rev() {
            site -= count_op_sites(op);
            steps.extend(kept_or_bound(op, scope.plan));
            match op {
                PlanOp::Let(clause) if needed.remove(&clause.name) => {
                    needed.append(&mut reads(&clause.expr)?);
                }
                PlanOp::LetSubquery { name, .. } if needed.contains(name) => return None,
                PlanOp::For { var, source } => {
                    let names = bound_by(var, source);
                    if !names.iter().any(|name| needed.contains(*name)) {
                        continue;
                    }
                    needed.retain(|name| !names.contains(&name.as_str()));
                    steps.push(match source {
                        PlanSource::VarRef(list) => {
                            needed.insert(list.clone());
                            Step::Each {
                                var,
                                list: Elements::Of(list),
                            }
                        }
                        PlanSource::Expression(list) => {
                            needed.append(&mut reads(list)?);
                            Step::Each {
                                var,
                                list: Elements::In(list),
                            }
                        }
                        PlanSource::Traversal { start, .. } if is_correlated_start(start) => {
                            return None;
                        }
                        _ => Step::Read {
                            site,
                            names: names.into_iter().map(str::to_string).collect(),
                        },
                    });
                }
                _ => {}
            }
        }
        match scope.before {
            Before::Start => next = scope.outer,
            Before::Standing => {
                if !needed.is_empty() {
                    let names = std::mem::take(&mut needed).into_iter().collect();
                    steps.push(Step::Standing { names });
                }
                break;
            }
            Before::Groups => break,
        }
    }
    if !needed.is_empty() {
        return None;
    }
    steps.reverse();
    Some(only_useful(steps, wanted))
}

/// `steps` without the conditions the rows gone through do not decide, and
/// without the variables that neither the conditions nor `wanted` read.
fn only_useful(mut steps: Vec<Step<'_>>, wanted: BTreeSet<String>) -> Vec<Step<'_>> {
    let mut known: BTreeSet<String> = BTreeSet::new();
    let decided = |expr: &Expr, known: &BTreeSet<String>| {
        reads(expr).is_some_and(|names| names.is_subset(known))
    };
    steps.retain_mut(|step| {
        match step {
            Step::Read { names, .. } | Step::Standing { names } => {
                known.extend(names.iter().cloned());
            }
            Step::Each { var, .. } => {
                known.insert(var.to_string());
            }
            Step::Let(clause) => {
                let computed = decided(&clause.expr, &known);
                if computed {
                    known.insert(clause.name.clone());
                }
                return computed;
            }
            Step::Keep(conditions) => {
                conditions.retain(|condition| decided(condition, &known));
                return !conditions.is_empty();
            }
        }
        true
    });
    let mut used = wanted;
    steps.reverse();
    steps.retain(|step| {
        match step {
            Step::Let(clause) => {
                let read = used.contains(&clause.name);
                if read {
                    expr_reads_into(&clause.expr, &mut used);
                }
                return read;
            }
            Step::Keep(conditions) => {
                for condition in conditions {
                    expr_reads_into(condition, &mut used);
                }
            }
            Step::Each { list, .. } => match list {
                Elements::Of(name) => {
                    used.insert(name.to_string());
                }
                Elements::In(expr) => expr_reads_into(expr, &mut used),
            },
            Step::Read { .. } | Step::Standing { .. } => {}
        }
        true
    });
    steps.reverse();
    steps
}

/// The variables a source binds, without those the parser invented.
fn bound_by<'p>(var: &'p str, source: &'p PlanSource) -> Vec<&'p str> {
    match source {
        PlanSource::Traversal {
            edge_var, path_var, ..
        } => [var, edge_var, path_var]
            .into_iter()
            .filter(|name| !is_synthetic_var(name))
            .collect(),
        _ => vec![var],
    }
}
