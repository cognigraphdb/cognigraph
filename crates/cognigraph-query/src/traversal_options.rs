//! The `OPTIONS { … }` of a traversal: what it may hold, and its values.
//!
//! An option is a constant, so it is known before any row is: a literal, or a
//! bind variable that is checked when its value is there.

use cognigraph_core::UniqueVertices;
use serde_json::Value;

use crate::ast::{Expr, ObjectField, UnaryOp};
use crate::validation::ValidationError;

const MIN_CONFIDENCE: &str = "minConfidence";
const UNIQUE_VERTICES: &str = "uniqueVertices";

/// The options of one traversal, the defaults for those it does not give.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct TraversalOptions {
    pub min_confidence: Option<f64>,
    pub unique_vertices: UniqueVertices,
}

/// Check the names and the literals; a bind variable has no value yet.
pub(crate) fn validate(options: &[ObjectField]) -> Result<(), ValidationError> {
    for (index, option) in options.iter().enumerate() {
        if options[..index].iter().any(|one| one.name == option.name) {
            return Err(ValidationError::DuplicateObjectField(option.name.clone()));
        }
    }
    resolve(options, |_| None).map(|_| ())
}

/// The values, with those of the bind variables from `bound`.
pub(crate) fn resolve<'a>(
    options: &[ObjectField],
    bound: impl Fn(&str) -> Option<&'a Value>,
) -> Result<TraversalOptions, ValidationError> {
    let mut resolved = TraversalOptions::default();
    for ObjectField { name, value } in options {
        let value = match value {
            Expr::BindVar(bind) => bound(bind).cloned(),
            other => Some(literal(other)),
        };
        match name.as_str() {
            MIN_CONFIDENCE => {
                if let Some(value) = value {
                    let least = value.as_f64().ok_or_else(|| wrong(name))?;
                    resolved.min_confidence = Some(least);
                }
            }
            UNIQUE_VERTICES => {
                if let Some(value) = value {
                    resolved.unique_vertices = match value.as_str() {
                        Some("path") => UniqueVertices::Path,
                        Some("global") => UniqueVertices::Global,
                        _ => return Err(wrong(name)),
                    };
                }
            }
            _ => return Err(ValidationError::UnknownTraversalOption(name.clone())),
        }
    }
    Ok(resolved)
}

/// What EXPLAIN shows for the two options: the value or the bind variable.
pub(crate) fn describe(options: &[ObjectField]) -> (Value, Value) {
    let shown = |wanted: &str| {
        let option = options.iter().find(|option| option.name == wanted)?;
        Some(match &option.value {
            Expr::BindVar(bind) => Value::String(format!("@{bind}")),
            other => match literal(other) {
                text @ Value::String(_) => text,
                number => Value::String(number.to_string()),
            },
        })
    };
    (
        shown(MIN_CONFIDENCE).unwrap_or(Value::Null),
        shown(UNIQUE_VERTICES).unwrap_or_else(|| "path".into()),
    )
}

/// The value of a literal an option may take, null for any other expression:
/// no option takes null.
fn literal(expr: &Expr) -> Value {
    match expr {
        Expr::Number(number) => Value::Number(number.clone()),
        Expr::String(text) => Value::String(text.clone()),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => match expr.as_ref() {
            Expr::Number(number) => number.as_f64().map_or(Value::Null, |n| (-n).into()),
            _ => Value::Null,
        },
        _ => Value::Null,
    }
}

fn wrong(name: &str) -> ValidationError {
    ValidationError::InvalidTraversalOption {
        name: name.to_string(),
        takes: if name == MIN_CONFIDENCE {
            "a number"
        } else {
            "\"path\", \"global\""
        },
    }
}
