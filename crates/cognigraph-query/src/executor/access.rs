//! `base.name` and `base[index]`: reading one part of a value.

use serde_json::Value;

use crate::ast::Expr;

use super::eval::{EvalCtx, eval_node, identifier_ref, read};
use super::{Env, ExecutionError};

pub(super) fn eval_field(
    base: &Expr,
    name: &str,
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<Value, ExecutionError> {
    part_of(base, env, ctx, |value| value.get(name))
}

pub(super) fn eval_index(
    base: &Expr,
    index: &Expr,
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<Value, ExecutionError> {
    let index = eval_node(index, env, ctx)?;
    part_of(base, env, ctx, |value| element(value, &index))
}

/// The part `pick` finds in `base`, null when there is none. A base that
/// exists already, as a row value or a bind variable, is read where it lies:
/// one element of a long list costs that element, not the list.
fn part_of(
    base: &Expr,
    env: &Env,
    ctx: &EvalCtx<'_>,
    pick: impl Fn(&Value) -> Option<&Value>,
) -> Result<Value, ExecutionError> {
    let held = match base {
        Expr::Identifier(parts) => identifier_ref(parts, env)?,
        Expr::BindVar(name) => ctx.bind_var(name)?,
        _ => {
            let value = eval_node(base, env, ctx)?;
            return Ok(pick(&value).cloned().unwrap_or(Value::Null));
        }
    };
    pick(held).map_or(Ok(Value::Null), |part| read(part, ctx))
}

/// An array takes a number, counted from the end when negative and with its
/// fraction cut off, as `SLICE` reads one; an object takes a string.
fn element<'v>(value: &'v Value, index: &Value) -> Option<&'v Value> {
    match (value, index) {
        (Value::Array(items), Value::Number(at)) => {
            let at = at.as_f64()?.trunc();
            let at = if at < 0.0 {
                at + items.len() as f64
            } else {
                at
            };
            // The cast saturates, far past the end of any array.
            (at >= 0.0).then(|| items.get(at as usize)).flatten()
        }
        (Value::Object(fields), Value::String(name)) => fields.get(name),
        _ => None,
    }
}
