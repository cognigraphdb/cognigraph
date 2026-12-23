//! Comparisons of one variable's fields with constants, joined by AND: what
//! a backend can decide by itself. A FILTER hands over those it has, and the
//! `filter` option of a search is made of nothing else.

use std::collections::HashMap;

use cognigraph_core::{FieldPredicate, PredicateOp};
use serde_json::Value;

use crate::ast::{BinaryOp, Expr, UnaryOp};
use crate::executor::negated;

/// One pushable comparison, with bind variables left symbolic so the same
/// analysis serves both execution and EXPLAIN.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PushPredicate {
    pub path: Vec<String>,
    pub op: PredicateOp,
    pub value: PushValue,
}

/// A constant: its value is known before any row is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PushValue {
    Literal(Value),
    Bind(String),
    /// A list with a bind variable somewhere in it.
    List(Vec<PushValue>),
}

impl PushValue {
    /// The value, or the name of a bind variable that has none.
    pub fn resolve(&self, bind_vars: &HashMap<String, Value>) -> Result<Value, String> {
        match self {
            Self::Literal(value) => Ok(value.clone()),
            Self::Bind(name) => bind_vars.get(name).cloned().ok_or_else(|| name.clone()),
            Self::List(items) => items.iter().map(|item| item.resolve(bind_vars)).collect(),
        }
    }
}

/// As a query writes it.
impl std::fmt::Display for PushValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Literal(value) => write!(f, "{value}"),
            Self::Bind(name) => write!(f, "@{name}"),
            Self::List(items) => {
                let items: Vec<String> = items.iter().map(Self::to_string).collect();
                write!(f, "[{}]", items.join(","))
            }
        }
    }
}

impl std::fmt::Display for PushPredicate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let op = match self.op {
            PredicateOp::Eq => "==",
            PredicateOp::Ne => "!=",
            PredicateOp::Lt => "<",
            PredicateOp::Le => "<=",
            PredicateOp::Gt => ">",
            PredicateOp::Ge => ">=",
            PredicateOp::In => "IN",
        };
        let path: Vec<String> = self.path.iter().map(|name| spelled(name)).collect();
        write!(f, ".{} {op} {}", path.join("."), self.value)
    }
}

/// A field name as a query writes it, so that a dot inside one does not read
/// as two.
fn spelled(name: &str) -> String {
    let plain = !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if plain {
        name.to_string()
    } else {
        format!("`{}`", name.replace('`', "``"))
    }
}

/// Decompose a filter into AND conjuncts, pushing every pushable one.
/// Returns true only if the WHOLE expression was pushed.
pub(crate) fn push_conjuncts(expr: &Expr, var: &str, out: &mut Vec<PushPredicate>) -> bool {
    if let Expr::Binary {
        left,
        op: BinaryOp::And,
        right,
    } = expr
    {
        // Pushable conjuncts can never error, so pushing one side while the
        // other stays residual is safe: the engine re-applies the full
        // expression to the surviving rows.
        let left_pushed = push_conjuncts(left, var, out);
        let right_pushed = push_conjuncts(right, var, out);
        return left_pushed && right_pushed;
    }
    if let Some(predicate) = as_push_predicate(expr, var) {
        out.push(predicate);
        return true;
    }
    false
}

/// `var.path <op> constant` (either side), for ops whose evaluation can
/// never error and whose semantics `FieldPredicate::matches` mirrors.
pub(crate) fn as_push_predicate(expr: &Expr, var: &str) -> Option<PushPredicate> {
    let Expr::Binary { left, op, right } = expr else {
        return None;
    };
    // `var.path IN <list>` pushes as a membership predicate (the flipped
    // form — constant IN var.path — is array-contains on a document field, a
    // different operation, and stays in-engine).
    if matches!(op, BinaryOp::In)
        && let Some(path) = var_path(left, var)
        && let Some(value) = in_value(right)
    {
        return Some(PushPredicate {
            path,
            op: PredicateOp::In,
            value,
        });
    }
    let op = match op {
        BinaryOp::Eq => PredicateOp::Eq,
        BinaryOp::Ne => PredicateOp::Ne,
        BinaryOp::Lt => PredicateOp::Lt,
        BinaryOp::Le => PredicateOp::Le,
        BinaryOp::Gt => PredicateOp::Gt,
        BinaryOp::Ge => PredicateOp::Ge,
        _ => return None,
    };
    if let (Some(path), Some(value)) = (var_path(left, var), push_value(right)) {
        return Some(PushPredicate { path, op, value });
    }
    if let (Some(path), Some(value)) = (var_path(right, var), push_value(left)) {
        let flipped = match op {
            PredicateOp::Lt => PredicateOp::Gt,
            PredicateOp::Le => PredicateOp::Ge,
            PredicateOp::Gt => PredicateOp::Lt,
            PredicateOp::Ge => PredicateOp::Le,
            symmetric => symmetric,
        };
        return Some(PushPredicate {
            path,
            op: flipped,
            value,
        });
    }
    None
}

fn var_path(expr: &Expr, var: &str) -> Option<Vec<String>> {
    let Expr::Identifier(parts) = expr else {
        return None;
    };
    (parts.len() >= 2 && parts[0] == var).then(|| parts[1..].to_vec())
}

/// RHS of a pushable IN: a list of constants or a bind variable. A bind
/// resolving to a non-array matches nothing — exactly like the evaluator.
fn in_value(expr: &Expr) -> Option<PushValue> {
    match expr {
        Expr::BindVar(_) | Expr::Array(_) => push_value(expr),
        _ => None,
    }
}

/// The constant `expr` is: a scalar, a negative number, a bind variable, or
/// a list of those.
pub(crate) fn push_value(expr: &Expr) -> Option<PushValue> {
    Some(PushValue::Literal(match expr {
        Expr::String(text) => Value::String(text.clone()),
        Expr::Number(number) => Value::Number(number.clone()),
        Expr::Bool(flag) => Value::Bool(*flag),
        Expr::Null => Value::Null,
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => match expr.as_ref() {
            Expr::Number(number) => negated(&Value::Number(number.clone())).ok()?,
            _ => return None,
        },
        Expr::BindVar(name) => return Some(PushValue::Bind(name.clone())),
        Expr::Array(items) => {
            let items: Vec<PushValue> = items.iter().map(push_value).collect::<Option<_>>()?;
            // A list that needs no bind variable is a literal like any other.
            let literals = items.iter().map(|item| match item {
                PushValue::Literal(value) => Some(value.clone()),
                PushValue::Bind(_) | PushValue::List(_) => None,
            });
            match literals.collect::<Option<Vec<Value>>>() {
                Some(literals) => Value::Array(literals),
                None => return Some(PushValue::List(items)),
            }
        }
        _ => return None,
    }))
}

/// The predicates with their values, or the name of a bind variable that
/// has none.
pub(crate) fn resolve_predicates(
    predicates: &[PushPredicate],
    bind_vars: &HashMap<String, Value>,
) -> Result<Vec<FieldPredicate>, String> {
    predicates
        .iter()
        .map(|p| {
            Ok(FieldPredicate {
                path: p.path.clone(),
                op: p.op,
                value: p.value.resolve(bind_vars)?,
            })
        })
        .collect()
}
