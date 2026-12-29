//! The `OPTIONS { … }` of a traversal: what it may hold, and its values. With
//! a target the best paths to it are returned, so other options go with it.
//!
//! An option is a constant, so it is known before any row is: a literal, or a
//! bind variable that is checked when its value is there.

use cognigraph_core::{MAX_SHORTEST_PATHS, PreferredPath, UniqueVertices};
use serde_json::Value;

use crate::ast::{Expr, ObjectField, UnaryOp};
use crate::validation::ValidationError;

const MIN_CONFIDENCE: &str = "minConfidence";
const UNIQUE_VERTICES: &str = "uniqueVertices";
const PREFER: &str = "prefer";
const K: &str = "k";

/// The options of one traversal, the defaults for those it does not give.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TraversalOptions {
    pub min_confidence: Option<f64>,
    pub unique_vertices: UniqueVertices,
    pub prefer: PreferredPath,
    /// How many paths to the target.
    pub k: usize,
}

impl Default for TraversalOptions {
    fn default() -> Self {
        Self {
            min_confidence: None,
            unique_vertices: UniqueVertices::default(),
            prefer: PreferredPath::default(),
            k: 1,
        }
    }
}

/// Check the names and the literals; a bind variable has no value yet.
pub(crate) fn validate(options: &[ObjectField], has_target: bool) -> Result<(), ValidationError> {
    for (index, option) in options.iter().enumerate() {
        if options[..index].iter().any(|one| one.name == option.name) {
            return Err(ValidationError::DuplicateObjectField(option.name.clone()));
        }
    }
    resolve(options, has_target, |_| None).map(|_| ())
}

/// The values, with those of the bind variables from `bound`.
pub(crate) fn resolve<'a>(
    options: &[ObjectField],
    has_target: bool,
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
            UNIQUE_VERTICES if has_target => {
                return Err(ValidationError::UniqueVerticesWithTarget);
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
            PREFER if !has_target => return Err(ValidationError::PreferWithoutTarget),
            PREFER => {
                if let Some(value) = value {
                    resolved.prefer = match value.as_str() {
                        Some("steps") => PreferredPath::Steps,
                        Some("score") => PreferredPath::Score,
                        _ => return Err(wrong(name)),
                    };
                }
            }
            K if !has_target => return Err(ValidationError::PathsWithoutTarget),
            K => {
                if let Some(value) = value {
                    let k = value.as_u64().and_then(|k| usize::try_from(k).ok());
                    let k = k.filter(|k| (1..=MAX_SHORTEST_PATHS).contains(k));
                    resolved.k = k.ok_or_else(|| wrong(name))?;
                }
            }
            _ => return Err(ValidationError::UnknownTraversalOption(name.clone())),
        }
    }
    Ok(resolved)
}

/// What EXPLAIN shows for each option: the value or the bind variable, and null
/// for one that does not apply.
pub(crate) struct Described {
    pub min_confidence: Value,
    pub unique_vertices: Value,
    pub prefer: Value,
    pub k: Value,
}

pub(crate) fn describe(options: &[ObjectField], has_target: bool) -> Described {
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
    let or_default = |wanted: &str, applies: bool, default: &str| match applies {
        true => shown(wanted).unwrap_or_else(|| default.into()),
        false => Value::Null,
    };
    let k = options.iter().find(|option| option.name == K);
    Described {
        min_confidence: shown(MIN_CONFIDENCE).unwrap_or(Value::Null),
        unique_vertices: or_default(UNIQUE_VERTICES, !has_target, "path"),
        prefer: or_default(PREFER, has_target, "steps"),
        // A number, as it is given.
        k: match k.map(|option| &option.value) {
            Some(Expr::BindVar(bind)) => Value::String(format!("@{bind}")),
            Some(other) => literal(other),
            None if has_target => 1.into(),
            None => Value::Null,
        },
    }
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

/// Holds [`MAX_SHORTEST_PATHS`].
const HOW_MANY: &str = "a whole number from 1 to 100";

fn wrong(name: &str) -> ValidationError {
    ValidationError::InvalidTraversalOption {
        name: name.to_string(),
        takes: match name {
            MIN_CONFIDENCE => "a number",
            PREFER => "\"steps\", \"score\"",
            K => HOW_MANY,
            _ => "\"path\", \"global\"",
        },
    }
}
