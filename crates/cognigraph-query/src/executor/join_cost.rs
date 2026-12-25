//! What it costs to evaluate an expression for one row, in units of one
//! small document read in a scan. Conditions on the rows of a join are
//! evaluated once to find its values and again when the query runs, so the
//! first time must not cost more than the scan it can save. The size of the
//! values an expression reads decides, not a clock: the same query on the
//! same data always reads the same documents.

use serde_json::Value;

use crate::ast::Expr;

use super::{BindVars, Env};

/// Bytes of a string that are as much work as one document.
const TEXT_UNIT: usize = 128;
/// Elements of a list, or fields of an object, that are.
const ITEMS_UNIT: usize = 4;

/// The values an expression reads.
#[derive(Default)]
pub(super) struct Cost<'e> {
    paths: Vec<&'e [String]>,
    /// The bind variables: the same for every row.
    fixed: usize,
}

fn units(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len() / TEXT_UNIT,
        Value::Array(items) => items.len() / ITEMS_UNIT,
        Value::Object(fields) => fields.len() / ITEMS_UNIT,
        _ => 0,
    }
}

impl<'e> Cost<'e> {
    pub fn of(exprs: impl IntoIterator<Item = &'e Expr>, bind_vars: &BindVars) -> Self {
        let mut cost = Self::default();
        let mut left: Vec<&Expr> = exprs.into_iter().collect();
        while let Some(expr) = left.pop() {
            match expr {
                Expr::Identifier(path) => cost.paths.push(path),
                Expr::BindVar(name) => cost.fixed += bind_vars.get(name).map_or(0, units),
                Expr::Field { base, .. } => left.push(base),
                Expr::Index { base, index: part } | Expr::Expand { base, each: part } => {
                    left.extend([base.as_ref(), part.as_ref()]);
                }
                Expr::Conditional {
                    condition,
                    then_branch,
                    else_branch,
                } => left.extend([
                    condition.as_ref(),
                    then_branch.as_ref(),
                    else_branch.as_ref(),
                ]),
                Expr::Array(items) => left.extend(items),
                Expr::Object(fields) => left.extend(fields.iter().map(|field| &field.value)),
                Expr::Unary { expr, .. } => left.push(expr),
                Expr::Binary {
                    left: a, right: b, ..
                } => left.extend([a.as_ref(), b.as_ref()]),
                Expr::FunctionCall { args, .. } => left.extend(args),
                Expr::Subquery(_)
                | Expr::String(_)
                | Expr::Number(_)
                | Expr::Bool(_)
                | Expr::Null
                | Expr::Current => {}
            }
        }
        cost
    }

    pub fn for_row(&self, env: &Env) -> usize {
        let read = |path: &&[String]| {
            let (root, fields) = path.split_first()?;
            let value: &Value = env.get(root)?;
            fields
                .iter()
                .try_fold(value, |value, field| value.get(field))
                .map(units)
        };
        self.fixed + self.paths.iter().filter_map(read).sum::<usize>()
    }
}
