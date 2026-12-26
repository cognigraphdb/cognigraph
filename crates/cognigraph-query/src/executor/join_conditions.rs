//! The conditions that tie the documents of a joined collection to the rows
//! before it: `o.customer == c._key`, `o.customer IN c.accounts`,
//! `o.total >= c.low`. They say what to read (`join_values.rs`) and which
//! documents to pair a row with (`join_pairs.rs`).

use cognigraph_core::PredicateOp;

use crate::ast::{BinaryOp, Expr};
use crate::comparison::{as_push_predicate, push_value, var_path};
use crate::planner::PlanOp;

/// A comparison with a bound: `<`, `<=`, `>` or `>=`, the field on its left.
pub(super) type Bounded<'p> = (PredicateOp, &'p Expr);

/// The bounds of each field that has any.
pub(super) type BoundedFields<'p> = Vec<(Vec<String>, Vec<Bounded<'p>>)>;

/// The conjuncts of every `FILTER` among `ops`.
pub(super) fn filters<'p>(ops: impl Iterator<Item = &'p PlanOp>) -> impl Iterator<Item = &'p Expr> {
    ops.filter_map(|op| match op {
        PlanOp::Filter(filter) => Some(conjuncts(filter)),
        _ => None,
    })
    .flatten()
}

pub(super) fn conjuncts(filter: &Expr) -> Vec<&Expr> {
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

/// `var.path == value`, either way round, or `var.path IN value`, which the
/// last part tells. Not with a constant: the store has those already.
pub(super) fn compared<'p>(
    condition: &'p Expr,
    var: &str,
) -> Option<(Vec<String>, &'p Expr, bool)> {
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

/// `var.path == value`, either way round, when `known` can tell the value.
/// Of any value, a list or a constant among them.
pub(super) fn equal_to<'p>(
    condition: &'p Expr,
    var: &str,
    known: &impl Fn(&Expr) -> bool,
) -> Option<(Vec<String>, &'p Expr)> {
    let Expr::Binary {
        left,
        op: BinaryOp::Eq,
        right,
    } = condition
    else {
        return None;
    };
    let on = |field: &Expr, value: &'p Expr| {
        let path = var_path(field, var).filter(|_| known(value));
        path.map(|path| (path, value))
    };
    on(left, right).or_else(|| on(right, left))
}

/// The bounds that `conditions` give fields of `var` and that `known` can
/// tell for a row. Not those with a constant.
pub(super) fn bounded<'p>(
    conditions: impl Iterator<Item = &'p Expr>,
    var: &str,
    known: impl Fn(&Expr) -> bool,
) -> BoundedFields<'p> {
    let mut fields: BoundedFields<'p> = Vec::new();
    for condition in conditions {
        let Some((path, bound)) = bound_of(condition, var).filter(|(_, (_, by))| known(by)) else {
            continue;
        };
        match fields.iter_mut().find(|(field, _)| *field == path) {
            Some((_, bounds)) => bounds.push(bound),
            None => fields.push((path, vec![bound])),
        }
    }
    fields
}

/// Whether there is a bound below and one above.
pub(super) fn is_two_sided(bounds: &[Bounded<'_>]) -> bool {
    let is_upper = |op| matches!(op, PredicateOp::Lt | PredicateOp::Le);
    let uppers = bounds.iter().filter(|(op, _)| is_upper(*op)).count();
    uppers > 0 && uppers < bounds.len()
}

/// `var.path < bound` and the like, either way round.
fn bound_of<'p>(condition: &'p Expr, var: &str) -> Option<(Vec<String>, Bounded<'p>)> {
    let Expr::Binary { left, op, right } = condition else {
        return None;
    };
    let (op, turned) = match op {
        BinaryOp::Lt => (PredicateOp::Lt, PredicateOp::Gt),
        BinaryOp::Le => (PredicateOp::Le, PredicateOp::Ge),
        BinaryOp::Gt => (PredicateOp::Gt, PredicateOp::Lt),
        BinaryOp::Ge => (PredicateOp::Ge, PredicateOp::Le),
        _ => return None,
    };
    if as_push_predicate(condition, var).is_some() {
        return None;
    }
    var_path(left, var)
        .map(|path| (path, (op, right.as_ref())))
        .or_else(|| var_path(right, var).map(|path| (path, (turned, left.as_ref()))))
}
