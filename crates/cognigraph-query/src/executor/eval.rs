use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

use cognigraph_core::{Membership, number_cmp};
use serde_json::{Map, Value, json};

use crate::ast::{BinaryOp, Expr, UnaryOp};
use crate::functions;

use super::depth::check_depth;
use super::memory::MemoryMeter;
use super::{BindVars, Binding, Env, ExecutionError};

/// Documents `DOCUMENT()` may read.
///
/// Deliberately SYNCHRONOUS. Row evaluation runs after all fetching (see
/// `materialize.rs`), and making `eval_expr` async to allow an inline fetch
/// would make every expression node an await point for one function. Instead a
/// miss is recorded and the caller re-runs with the ids resolved — see
/// `execute_backend_plan`.
// `Send + Sync` because the run context crosses an await point on the async
// backend path.
pub(super) trait DocumentSource: Send + Sync {
    /// Resolved document for a `collection/key` id, if already known.
    fn get(&self, id: &str) -> Option<Value>;
    /// Record an id this evaluation needed but could not resolve.
    fn miss(&self, _id: &str) {}
}

/// What an expression may read besides its row.
#[derive(Clone, Copy)]
pub(super) struct EvalCtx<'a> {
    pub bind_vars: &'a BindVars,
    pub documents: Option<&'a dyn DocumentSource>,
    /// The query's memory budget, when one applies.
    pub memory: Option<&'a MemoryMeter>,
    /// `IN` lists prepared for the query, when the caller keeps them.
    pub lists: Option<&'a ListCache>,
    /// Set once this round of a backend read has met a read it could not
    /// resolve yet; see [`eval_expr`].
    pub provisional: Option<&'a AtomicBool>,
}

impl<'a> EvalCtx<'a> {
    pub fn new(bind_vars: &'a BindVars) -> Self {
        Self {
            bind_vars,
            documents: None,
            memory: None,
            lists: None,
            provisional: None,
        }
    }
}

/// `IN` lists that are the same for every row of a query, hashed once:
/// a bind variable, an array of literals, or a variable holding a shared
/// value (an uncorrelated subquery's result). Keyed by the address of the
/// list expression, which lives as long as the query's plan.
#[derive(Default)]
pub(super) struct ListCache {
    lists: Mutex<HashMap<usize, CachedList>>,
}

struct CachedList {
    set: Arc<Membership>,
    /// The shared value the set was built from; a later run of the
    /// subquery binds a new one, and the set is rebuilt for it.
    from: Option<Arc<Value>>,
}

static NULL: Value = Value::Null;

fn is_literal(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null
    )
}

/// The prepared set for `list`, if it is one the query can keep.
fn cached_list(
    cache: &ListCache,
    list: &Expr,
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<Option<Arc<Membership>>, ExecutionError> {
    let shared = match list {
        Expr::BindVar(_) => None,
        Expr::Array(items) if items.iter().all(is_literal) => None,
        Expr::Identifier(parts) if parts.len() == 1 => match env.get(&parts[0]) {
            Some(Binding::Shared(value)) => Some(value),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let key = list as *const Expr as usize;
    let Ok(mut lists) = cache.lists.lock() else {
        return Ok(None);
    };
    if let Some(found) = lists.get(&key) {
        let current = match (&found.from, shared) {
            (None, None) => true,
            (Some(from), Some(value)) => Arc::ptr_eq(from, value),
            _ => false,
        };
        if current {
            return Ok(Some(found.set.clone()));
        }
    }
    let set = match list {
        Expr::BindVar(name) => {
            let value = ctx
                .bind_vars
                .get(name)
                .ok_or_else(|| ExecutionError::BindVariableNotFound(name.clone()))?;
            check_depth(value)?;
            membership_of(value)
        }
        Expr::Array(items) => {
            let values = items
                .iter()
                .map(|item| eval_node(item, env, ctx))
                .collect::<Result<Vec<_>, _>>()?;
            Membership::new(&values)
        }
        _ => membership_of(shared.map_or(&NULL, |value| value.as_ref())),
    };
    let set = Arc::new(set);
    lists.insert(
        key,
        CachedList {
            set: set.clone(),
            from: shared.cloned(),
        },
    );
    Ok(Some(set))
}

/// A non-array list contains nothing.
fn membership_of(value: &Value) -> Membership {
    match value {
        Value::Array(items) => Membership::new(items),
        _ => Membership::default(),
    }
}

/// `needle IN list`, reading the list in place rather than copying it.
fn eval_in(
    needle: &Value,
    list: &Expr,
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<bool, ExecutionError> {
    if let Some(cache) = ctx.lists
        && let Some(set) = cached_list(cache, list, env, ctx)?
    {
        return Ok(set.contains(needle));
    }
    let contains = |value: &Value| match value {
        Value::Array(items) => items.iter().any(|item| values_equal(item, needle)),
        _ => false,
    };
    match list {
        Expr::BindVar(name) => {
            let value = ctx
                .bind_vars
                .get(name)
                .ok_or_else(|| ExecutionError::BindVariableNotFound(name.clone()))?;
            check_depth(value)?;
            Ok(contains(value))
        }
        Expr::Identifier(parts) => {
            let value = identifier_ref(parts, env)?;
            check_depth(value)?;
            Ok(contains(value))
        }
        _ => Ok(contains(&eval_node(list, env, ctx)?)),
    }
}

/// `DOCUMENT(id_or_ids)` — resolve an id, or an array of ids, to documents.
/// An unresolved id yields null and is recorded so the caller can fetch it.
fn eval_document(args: &[Value], ctx: &EvalCtx<'_>) -> Value {
    let Some(source) = ctx.documents else {
        return Value::Null;
    };
    let resolve = |value: &Value| -> Value {
        let Some(id) = value.as_str() else {
            return Value::Null;
        };
        match source.get(id) {
            Some(doc) => doc,
            None => {
                source.miss(id);
                Value::Null
            }
        }
    };
    match &args[0] {
        Value::Array(ids) => Value::Array(ids.iter().map(resolve).collect()),
        single => resolve(single),
    }
}

/// Evaluate one top-level expression. Under a memory budget this starts a
/// fresh count of what the expression reads; see `memory.rs`.
///
/// A read that is not fetched yet answers null for its round, and the round
/// is run again once the read is fetched. A type error in such a round may
/// stand on that null, so the expression answers null instead and the round
/// goes on, recording every read it needs. Only a round with nothing left
/// to fetch is kept, and there the same error is final.
pub(super) fn eval_expr(
    expr: &Expr,
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<Value, ExecutionError> {
    if let Some(memory) = ctx.memory {
        memory.begin();
    }
    match eval_node(expr, env, ctx) {
        Err(ExecutionError::ExpectedNumber | ExecutionError::ExpectedBool)
            if is_provisional(ctx.provisional) =>
        {
            Ok(Value::Null)
        }
        result => result,
    }
}

/// Whether the round has met a read it could not resolve yet, so its values
/// may be placeholders.
pub(super) fn is_provisional(flag: Option<&AtomicBool>) -> bool {
    flag.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed))
}

fn eval_node(expr: &Expr, env: &Env, ctx: &EvalCtx<'_>) -> Result<Value, ExecutionError> {
    match expr {
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => {
            // Strictly `true`, exactly as FILTER decides — a non-boolean
            // condition takes the else branch rather than being coerced.
            let taken = match eval_node(condition, env, ctx)? {
                Value::Bool(true) => then_branch,
                _ => else_branch,
            };
            eval_node(taken, env, ctx)
        }
        Expr::Field { base, name } => {
            let value = eval_node(base, env, ctx)?;
            Ok(value.get(name).cloned().unwrap_or(Value::Null))
        }
        Expr::Identifier(parts) => eval_identifier(parts, env, ctx),
        Expr::BindVar(name) => {
            let value = ctx
                .bind_vars
                .get(name)
                .ok_or_else(|| ExecutionError::BindVariableNotFound(name.clone()))?;
            check_depth(value)?;
            if let Some(memory) = ctx.memory {
                memory.read_value(value)?;
            }
            Ok(value.clone())
        }
        Expr::String(value) => {
            if let Some(memory) = ctx.memory {
                memory.read(48 + value.len() as u64)?;
            }
            Ok(Value::String(value.clone()))
        }
        Expr::Number(value) => Ok(Value::Number(value.clone())),
        Expr::Bool(value) => Ok(Value::Bool(*value)),
        Expr::Null => Ok(Value::Null),
        Expr::Array(items) => items
            .iter()
            .map(|item| eval_node(item, env, ctx))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Expr::Object(fields) => {
            let mut obj = Map::new();
            for field in fields {
                obj.insert(field.name.clone(), eval_node(&field.value, env, ctx)?);
            }
            Ok(Value::Object(obj))
        }
        Expr::Unary { op, expr } => eval_unary(*op, expr, env, ctx),
        Expr::Binary { left, op, right } => eval_binary(left, *op, right, env, ctx),
        Expr::FunctionCall { name, args } => eval_function(name, args, env, ctx),
        // Subqueries are planned into PlanOp::LetSubquery and executed by
        // the pipeline; validation restricts them to LET values.
        Expr::Subquery(_) => Err(ExecutionError::Backend(
            "subquery in unsupported position".into(),
        )),
    }
}

/// The value an identifier path names, in place.
fn identifier_ref<'v>(parts: &[String], env: &'v Env) -> Result<&'v Value, ExecutionError> {
    let Some(root) = parts.first() else {
        return Ok(&NULL);
    };
    // Walk by reference and clone only the accessed leaf — cloning the
    // root first would copy the whole document per identifier access
    // (measured ~2-4x on scan/COLLECT benchmarks; see
    // docs/research/benchmarks/native-backend.md).
    let mut value: &Value = env
        .get(root)
        .ok_or_else(|| ExecutionError::IdentifierNotFound(root.clone()))?;
    // Missing path segments yield null (document-store semantics); only an
    // unknown root identifier is an error, and validation rules that out.
    for part in &parts[1..] {
        match value.get(part) {
            Some(next) => value = next,
            None => return Ok(&NULL),
        }
    }
    Ok(value)
}

fn eval_identifier(
    parts: &[String],
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<Value, ExecutionError> {
    let value = identifier_ref(parts, env)?;
    // Checked and counted before the copy, so a value that is too deep or
    // over budget is never duplicated.
    check_depth(value)?;
    if let Some(memory) = ctx.memory {
        memory.read_value(value)?;
    }
    Ok(value.clone())
}

fn eval_unary(
    op: UnaryOp,
    expr: &Expr,
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<Value, ExecutionError> {
    let value = eval_node(expr, env, ctx)?;
    match op {
        UnaryOp::Not => Ok(Value::Bool(!bool_from(&value)?)),
        UnaryOp::Neg => match exact_integer(&value).and_then(|n| integer_value(-n)) {
            Some(negated) => Ok(negated),
            None => Ok(json!(-number_from_value(&value)?)),
        },
    }
}

fn eval_binary(
    left: &Expr,
    op: BinaryOp,
    right: &Expr,
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<Value, ExecutionError> {
    if op == BinaryOp::And {
        if !bool_from(&eval_node(left, env, ctx)?)? {
            return Ok(Value::Bool(false));
        }
        return Ok(Value::Bool(bool_from(&eval_node(right, env, ctx)?)?));
    }
    if op == BinaryOp::Or {
        if bool_from(&eval_node(left, env, ctx)?)? {
            return Ok(Value::Bool(true));
        }
        return Ok(Value::Bool(bool_from(&eval_node(right, env, ctx)?)?));
    }

    if op == BinaryOp::In {
        let needle = eval_node(left, env, ctx)?;
        return Ok(Value::Bool(eval_in(&needle, right, env, ctx)?));
    }
    let left_value = eval_node(left, env, ctx)?;
    let right_value = eval_node(right, env, ctx)?;
    match op {
        BinaryOp::Eq => Ok(Value::Bool(values_equal(&left_value, &right_value))),
        BinaryOp::Ne => Ok(Value::Bool(!values_equal(&left_value, &right_value))),
        BinaryOp::Lt => compare_values(&left_value, &right_value, Ordering::Less),
        BinaryOp::Le => compare_ordered(&left_value, &right_value, |ord| {
            ord == Ordering::Less || ord == Ordering::Equal
        }),
        BinaryOp::Gt => compare_values(&left_value, &right_value, Ordering::Greater),
        BinaryOp::Ge => compare_ordered(&left_value, &right_value, |ord| {
            ord == Ordering::Greater || ord == Ordering::Equal
        }),
        BinaryOp::And | BinaryOp::Or | BinaryOp::In => {
            unreachable!("handled before operand evaluation")
        }
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
            arithmetic(op, &left_value, &right_value)
        }
    }
}

/// Integer operands give an integer result while it is exact: a result
/// between -2^63 and 2^64 - 1, whichever 64-bit kind each operand is, and a
/// division only when it leaves no remainder. Anything else is computed as
/// doubles, where a division by zero yields null.
fn arithmetic(op: BinaryOp, left: &Value, right: &Value) -> Result<Value, ExecutionError> {
    let l = number_from_value(left)?;
    let r = number_from_value(right)?;
    if let (Some(a), Some(b)) = (exact_integer(left), exact_integer(right)) {
        let exact = match op {
            BinaryOp::Add => a.checked_add(b),
            BinaryOp::Sub => a.checked_sub(b),
            BinaryOp::Mul => a.checked_mul(b),
            _ if a.checked_rem(b) == Some(0) => a.checked_div(b),
            _ => None,
        };
        if let Some(value) = exact.and_then(integer_value) {
            return Ok(value);
        }
    }
    Ok(json!(match op {
        BinaryOp::Add => l + r,
        BinaryOp::Sub => l - r,
        BinaryOp::Mul => l * r,
        _ => l / r,
    }))
}

/// Null is falsy in boolean contexts (NOT/AND/OR), consistent with filters.
fn bool_from(value: &Value) -> Result<bool, ExecutionError> {
    match value {
        Value::Bool(b) => Ok(*b),
        Value::Null => Ok(false),
        _ => Err(ExecutionError::ExpectedBool),
    }
}

/// CGQL equality, shared with filter pushdown: numbers by exact value, so a
/// stored `2` equals the literal `2.0` and integers above 2^53 stay apart.
pub(super) fn values_equal(left: &Value, right: &Value) -> bool {
    cognigraph_core::values_equal(left, right)
}

fn compare_values(
    left: &Value,
    right: &Value,
    expected: Ordering,
) -> Result<Value, ExecutionError> {
    compare_ordered(left, right, |ord| ord == expected)
}

fn compare_ordered(
    left: &Value,
    right: &Value,
    predicate: impl FnOnce(Ordering) -> bool,
) -> Result<Value, ExecutionError> {
    Ok(Value::Bool(match (left, right) {
        (Value::Number(left), Value::Number(right)) => predicate(number_cmp(left, right)),
        (Value::String(left), Value::String(right)) => predicate(left.cmp(right)),
        _ => false,
    }))
}

fn eval_function(
    name: &str,
    args: &[Expr],
    env: &Env,
    ctx: &EvalCtx<'_>,
) -> Result<Value, ExecutionError> {
    let Some(def) = functions::lookup(name) else {
        return Err(ExecutionError::UnsupportedFunction(name.to_string()));
    };
    if name.eq_ignore_ascii_case("DOCUMENT") {
        // Registered in the function table so name and arity validate like any
        // other, but resolved here because it reads documents, not just values.
        let values = args
            .iter()
            .map(|arg| eval_node(arg, env, ctx))
            .collect::<Result<Vec<_>, _>>()?;
        let documents = eval_document(&values, ctx);
        check_depth(&documents)?;
        if let Some(memory) = ctx.memory {
            memory.read_value(&documents)?;
        }
        return Ok(documents);
    }
    let values = args
        .iter()
        .map(|arg| eval_node(arg, env, ctx))
        .collect::<Result<Vec<_>, _>>()?;
    let Some(memory) = ctx.memory else {
        return Ok(def.call(&values));
    };
    // The one built-in whose result can be far larger than its arguments.
    if name.eq_ignore_ascii_case("REGEX_REPLACE") {
        let limit = memory.remaining();
        let replaced =
            functions::regex_replace_bounded(&values, limit).ok_or_else(|| memory.exceeded())?;
        memory.read_value(&replaced)?;
        return Ok(replaced);
    }
    let result = def.call(&values);
    memory.read_value(&result)?;
    Ok(result)
}

pub(super) fn number_from_value(value: &Value) -> Result<f64, ExecutionError> {
    value.as_f64().ok_or(ExecutionError::ExpectedNumber)
}

/// An integer operand, signed or unsigned, widened so that any two of them
/// combine without overflow (a product of two 64-bit values is checked).
fn exact_integer(value: &Value) -> Option<i128> {
    value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
}

/// An exact result as a JSON integer, when one of the 64-bit kinds holds it.
fn integer_value(value: i128) -> Option<Value> {
    i64::try_from(value)
        .map(Value::from)
        .or_else(|_| u64::try_from(value).map(Value::from))
        .ok()
}
