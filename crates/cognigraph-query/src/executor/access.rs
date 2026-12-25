//! `base.name`, `base[index]` and `base[*]`: reading parts of a value.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;

use crate::ast::Expr;

use super::eval::{EvalCtx, Within, eval_node, identifier_ref, is_literal, read};
use super::memory::list_weight;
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
    if let Some(within) = ctx.within
        && !is_literal(index)
    {
        let index = within.indexes.value(index, env, ctx)?;
        return part_of(base, env, ctx, |value| element(value, &index));
    }
    let index = eval_node(index, env, ctx)?;
    part_of(base, env, ctx, |value| element(value, &index))
}

/// The indexes that an expansion, with those inside it, reads of its elements.
/// They depend on the row and not on the element, so each is computed once,
/// when the first element asks for it.
///
/// Keyed by the address of the index, which outlives the evaluation of the
/// expansion that this belongs to.
#[derive(Default)]
pub(super) struct Indexes(RefCell<Vec<(*const Expr, Rc<Value>)>>);

impl Indexes {
    fn value(
        &self,
        index: &Expr,
        env: &Env,
        ctx: &EvalCtx<'_>,
    ) -> Result<Rc<Value>, ExecutionError> {
        let known = |(at, value): &(*const Expr, Rc<Value>)| {
            std::ptr::eq(*at, index).then(|| Rc::clone(value))
        };
        if let Some(value) = self.0.borrow().iter().find_map(known) {
            return Ok(value);
        }
        let outside = EvalCtx {
            within: None,
            ..*ctx
        };
        let value = Rc::new(eval_node(index, env, &outside)?);
        self.0.borrow_mut().push((index, Rc::clone(&value)));
        Ok(value)
    }
}

/// How many elements are read between two looks at the clock.
const CHECKED_EVERY: usize = 1024;

/// A list of what `each` reads of the elements of `base`, empty when that is
/// not an array.
pub(super) fn eval_expand(
    base: &Expr,
    each: &Expr,
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<Value, ExecutionError> {
    let built;
    let value = match held(base, env, ctx)? {
        Some(held) => held,
        None => {
            built = eval_node(base, env, ctx)?;
            &built
        }
    };
    let Value::Array(items) = value else {
        return Ok(Value::Array(Vec::new()));
    };
    if let Some(memory) = ctx.memory {
        // The list itself; what an element gives is counted as it is read.
        memory.read(list_weight(items.len()))?;
    }
    let own = Indexes::default();
    let indexes = ctx.within.map_or(&own, |within| within.indexes);
    let mut out = Vec::with_capacity(items.len());
    for (at, item) in items.iter().enumerate() {
        // An expansion inside another may be one of many short ones.
        if at % CHECKED_EVERY == 0 && (at > 0 || ctx.within.is_some()) {
            ctx.deadline.check()?;
        }
        let ctx = EvalCtx {
            within: Some(Within {
                element: item,
                indexes,
            }),
            ..*ctx
        };
        out.push(eval_node(each, env, &ctx)?);
    }
    Ok(Value::Array(out))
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
    match held(base, env, ctx)? {
        Some(held) => pick(held).map_or(Ok(Value::Null), |part| read(part, ctx)),
        None => {
            let value = eval_node(base, env, ctx)?;
            Ok(pick(&value).cloned().unwrap_or(Value::Null))
        }
    }
}

/// The value of `base` where it lies, unless it has to be computed.
fn held<'v>(
    base: &Expr,
    env: &'v Env,
    ctx: &EvalCtx<'v>,
) -> Result<Option<&'v Value>, ExecutionError> {
    Ok(match base {
        Expr::Identifier(parts) => Some(identifier_ref(parts, env)?),
        Expr::BindVar(name) => Some(ctx.bind_var(name)?),
        Expr::Current => Some(ctx.element()),
        _ => None,
    })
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

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
