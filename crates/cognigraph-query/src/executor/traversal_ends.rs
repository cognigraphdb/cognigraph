//! Where a traversal goes from and to: its ends as the query writes them, as
//! the ids they have once or in one row, and what is the same between any two.

use cognigraph_core::{Direction, EdgeSource, PathTarget, PreferredPath, TraversalOpts};
use serde_json::Value;

use super::eval::{EvalCtx, eval_expr};
use super::limit::validation;
use super::run::RunCx;
use super::{BindVars, Env, ExecutionError};
use crate::ast::{Direction as AstDirection, Ends, Expr};
use crate::planner::PlanSource;
use crate::traversal_options;
use crate::validation::{calls_document, reads_variable};

/// The per-edge decay of a traversal's path score, the same in the backend
/// and in-memory engines: a CGQL traversal has no option to change it.
const PATH_DECAY: f64 = 0.8;

/// The ids a traversal goes between, and with them the key of what it found.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct EndIds {
    pub start: String,
    pub target: Option<String>,
}

impl EndIds {
    /// The ids of ends that read no row.
    pub fn fixed(ends: &Ends, cx: &EvalCtx<'_>) -> Result<Self, ExecutionError> {
        let value = |end| eval_expr(end, &Env::new(), cx);
        Ok(Self {
            start: id(value(&ends.start)?).map_err(ExecutionError::TraversalStartNotId)?,
            target: match &ends.target {
                Some(target) => {
                    Some(id(value(target)?).map_err(ExecutionError::TraversalTargetNotId)?)
                }
                None => None,
            },
        })
    }

    /// The ids in the row `env`. One that is not a string gives none, rather
    /// than failing the query: on a real graph an edge endpoint can be absent,
    /// and one bad row should not take the whole result with it.
    pub fn of_row(
        ends: &Ends,
        env: &Env,
        cx: &EvalCtx<'_>,
    ) -> Result<Option<Self>, ExecutionError> {
        // Both before either is judged: a read that one of them misses goes
        // out together with that of the other.
        let start = eval_expr(&ends.start, env, cx)?;
        let target = match &ends.target {
            Some(target) => Some(eval_expr(target, env, cx)?),
            None => None,
        };
        let text = |value: &Value| value.as_str().map(str::to_string);
        Ok(match (text(&start), target.as_ref().map(text)) {
            (Some(start), None) => Some(Self {
                start,
                target: None,
            }),
            (Some(start), Some(Some(target))) => Some(Self {
                start,
                target: Some(target),
            }),
            _ => None,
        })
    }

    /// Refuse an end that is the same in every row and no id, whatever the
    /// other end reads.
    pub fn check_constant(ends: &Ends, cx: &EvalCtx<'_>) -> Result<(), ExecutionError> {
        let constant = |end: &Expr| !reads_variable(end) && !calls_document(end);
        if constant(&ends.start) {
            id(eval_expr(&ends.start, &Env::new(), cx)?)
                .map_err(ExecutionError::TraversalStartNotId)?;
        }
        if let Some(target) = ends.target.as_ref().filter(|target| constant(target)) {
            id(eval_expr(target, &Env::new(), cx)?)
                .map_err(ExecutionError::TraversalTargetNotId)?;
        }
        Ok(())
    }
}

impl EndIds {
    /// Charge a search for paths before it starts: as one row, found or not,
    /// because looking for them is what costs.
    pub fn charge_search(&self, cx: &RunCx<'_>) -> Result<(), ExecutionError> {
        cx.charge(usize::from(self.target.is_some()))
    }

    /// Charge what was found, the first path to a target with its search.
    pub fn charge_paths(&self, found: usize, cx: &RunCx<'_>) -> Result<(), ExecutionError> {
        cx.charge(match self.target {
            Some(_) => found.saturating_sub(1),
            None => found,
        })
    }
}

/// The id a value is, or the kind of value it is instead.
fn id(value: Value) -> Result<String, String> {
    Err(match value {
        Value::String(id) => return Ok(id),
        Value::Number(_) => "a number",
        Value::Bool(_) => "a boolean",
        Value::Null => "null",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
    .to_string())
}

/// Does an end of this traversal read the enclosing row? See
/// [`crate::validation::reads_variable`].
pub(super) fn is_correlated(ends: &Ends) -> bool {
    ends.exprs().any(reads_variable)
}

/// How to walk a traversal, everything but its ends.
#[derive(Debug, Clone)]
pub(super) struct Route {
    opts: TraversalOpts,
    prefer: PreferredPath,
    k: usize,
}

impl Route {
    /// That of the traversal `source`, with a minimum confidence taken from a
    /// `FILTER` when there is one.
    pub fn new(
        source: &PlanSource,
        filtered: Option<f64>,
        bind_vars: &BindVars,
    ) -> Result<Self, ExecutionError> {
        let PlanSource::Traversal {
            min_depth,
            max_depth,
            edges,
            ends,
            options,
            ..
        } = source
        else {
            unreachable!("only a traversal has traversal options")
        };
        // Every bind variable is there by now; without one an option is refused.
        let bound = |name: &str| Some(bind_vars.get(name).unwrap_or(&Value::Null));
        let options = traversal_options::resolve(options, ends.target.is_some(), bound)
            .map_err(validation)?;
        let edges = edges.iter().map(|edges| {
            let direction = match edges.direction {
                AstDirection::Outbound => Direction::Outbound,
                AstDirection::Inbound => Direction::Inbound,
                AstDirection::Any => Direction::Any,
            };
            EdgeSource::new(&edges.collection, direction)
        });
        let opts = TraversalOpts {
            max_depth: *max_depth,
            min_depth: *min_depth,
            edges: edges.collect(),
            min_confidence: match (options.min_confidence, filtered) {
                (Some(option), Some(filter)) => Some(option.max(filter)),
                (option, filter) => option.or(filter),
            },
            path_decay: PATH_DECAY,
            unique_vertices: options.unique_vertices,
            target: None,
        };
        Ok(Self {
            opts,
            prefer: options.prefer,
            k: options.k,
        })
    }

    /// The options of the traversal between `ends`.
    pub fn between(&self, ends: &EndIds) -> TraversalOpts {
        let target = ends.target.as_ref().map(|target| PathTarget {
            vertex: target.clone(),
            prefer: self.prefer,
            k: self.k,
        });
        TraversalOpts {
            target,
            ..self.opts.clone()
        }
    }
}
