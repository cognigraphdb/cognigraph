//! What both engines need of a traversal source, and the walk of the
//! in-memory one. Native walks its own edges, by the same rules and in the
//! same order.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use cognigraph_core::{Direction, EdgeSource, TraversalOpts, UniqueVertices};
use serde_json::{Value, json};

use super::limit::validation;
use super::run::TraversalHit;
use super::{BindVars, ExecutionError, InMemoryDataset};
use crate::ast::{Direction as AstDirection, Expr};
use crate::planner::PlanSource;
use crate::traversal_options;

/// The per-edge decay of a traversal's path score, the same in the backend
/// and in-memory engines: a CGQL traversal has no option to change it.
const PATH_DECAY: f64 = 0.8;

/// How to walk the traversal `source`, everything but its start, with a
/// minimum confidence taken from a `FILTER` when there is one.
pub(super) fn opts(
    source: &PlanSource,
    filtered: Option<f64>,
    bind_vars: &BindVars,
) -> Result<TraversalOpts, ExecutionError> {
    let PlanSource::Traversal {
        min_depth,
        max_depth,
        edges,
        options,
        ..
    } = source
    else {
        unreachable!("only a traversal has traversal options")
    };
    // Every bind variable is there by now; without one an option is refused.
    let bound = |name: &str| Some(bind_vars.get(name).unwrap_or(&Value::Null));
    let options = traversal_options::resolve(options, bound).map_err(validation)?;
    let edges = edges.iter().map(|edges| {
        let direction = match edges.direction {
            AstDirection::Outbound => Direction::Outbound,
            AstDirection::Inbound => Direction::Inbound,
            AstDirection::Any => Direction::Any,
        };
        EdgeSource::new(&edges.collection, direction)
    });
    Ok(TraversalOpts {
        max_depth: *max_depth,
        min_depth: *min_depth,
        edges: edges.collect(),
        min_confidence: match (options.min_confidence, filtered) {
            (Some(option), Some(filter)) => Some(option.max(filter)),
            (option, filter) => option.or(filter),
        },
        path_decay: PATH_DECAY,
        unique_vertices: options.unique_vertices,
    })
}

/// Does this traversal start expression read the enclosing row? See
/// [`crate::validation::reads_variable`].
pub(super) fn is_correlated_start(start: &Expr) -> bool {
    crate::validation::reads_variable(start)
}

/// An uncorrelated start, evaluated once, as the id it must be.
pub(super) fn start_id(value: Value) -> Result<String, ExecutionError> {
    match value {
        Value::String(id) => Ok(id),
        other => Err(ExecutionError::TraversalStartNotId(
            match other {
                Value::Number(_) => "a number",
                Value::Bool(_) => "a boolean",
                Value::Null => "null",
                Value::Array(_) => "an array",
                Value::Object(_) => "an object",
                Value::String(_) => unreachable!("matched above"),
            }
            .to_string(),
        )),
    }
}

/// A path on its way through the graph.
struct Walk {
    current: String,
    vertices: Vec<Value>,
    edges: Vec<Value>,
    /// The product of the edges' confidences.
    confidence: f64,
}

/// The rows of an edge collection in `_key` order, and the direction they are
/// followed in.
type Edges<'a> = (Vec<&'a Value>, Direction);

/// Breadth-first walk over in-memory edge collections.
///
/// Shared by the materialized (uncorrelated) path and the per-row resolution a
/// correlated traversal needs, so both agree on depth, cycle and path
/// semantics by construction rather than by two implementations matching.
/// Each path carries `vertices`, `edges`, `depth` and `score`, the fields
/// of the backend's `TraversalPath`.
pub(super) fn hits(
    dataset: &InMemoryDataset,
    start: &str,
    opts: &TraversalOpts,
) -> Result<Vec<TraversalHit>, ExecutionError> {
    let edges = opts.edges.iter().map(|edges| {
        let mut rows: Vec<&Value> = dataset.collection(&edges.collection)?.iter().collect();
        rows.sort_by_key(|edge| edge.get("_key").and_then(Value::as_str));
        Ok((rows, edges.direction))
    });
    let edges = edges.collect::<Result<Vec<Edges>, ExecutionError>>()?;
    let mut found = Vec::new();
    let mut level = vec![Walk {
        current: start.to_string(),
        vertices: vec![vertex(dataset, start)],
        edges: Vec::new(),
        confidence: 1.0,
    }];
    let global = opts.unique_vertices == UniqueVertices::Global;
    // Each vertex met, with its depth and its place in that level.
    let mut reached = HashMap::from([(start.to_string(), (0, 0))]);
    for depth in 0..=opts.max_depth {
        if depth >= opts.min_depth {
            found.extend(level.iter().map(|walk| hit(walk, opts.path_decay)));
        }
        if depth == opts.max_depth || level.is_empty() {
            break;
        }
        let mut next: Vec<Walk> = Vec::new();
        for walk in &level {
            let steps = edges.iter().flat_map(|edges| steps(edges, &walk.current));
            for (edge, to) in steps {
                let own = edge_confidence(edge);
                if opts.min_confidence.is_some_and(|least| own < least) {
                    continue;
                }
                let confidence = walk.confidence * own;
                let step = || Walk {
                    current: to.to_string(),
                    vertices: [&walk.vertices[..], &[vertex(dataset, to)]].concat(),
                    edges: [&walk.edges[..], std::slice::from_ref(edge)].concat(),
                    confidence,
                };
                if global {
                    match reached.entry(to.to_string()) {
                        Entry::Vacant(entry) => {
                            entry.insert((depth + 1, next.len()));
                        }
                        Entry::Occupied(entry) => {
                            let (at, place) = *entry.get();
                            if at == depth + 1 && confidence > next[place].confidence {
                                next[place] = step();
                            }
                            continue;
                        }
                    }
                } else if on_path(walk, to) {
                    continue;
                }
                next.push(step());
            }
        }
        level = next;
    }
    Ok(found)
}

fn hit(walk: &Walk, path_decay: f64) -> TraversalHit {
    let path = json!({
        "vertices": walk.vertices,
        "edges": walk.edges,
        "depth": walk.edges.len(),
        "score": path_score(&walk.edges, path_decay)
    });
    TraversalHit {
        vertex: walk.vertices.last().cloned().unwrap_or_default().into(),
        edge: Some(walk.edges.last().cloned().unwrap_or_default().into()),
        path: Some(path.into()),
    }
}

/// An edge's confidence in a path score: its numeric `confidence`, or 1.0
/// when that is missing, null or not a number, as Native scores it.
fn edge_confidence(edge: &Value) -> f64 {
    edge.get("confidence")
        .and_then(Value::as_f64)
        .unwrap_or(1.0)
}

/// A path's score as Native's `TraversalPath::score`: the product of its
/// edge confidences times the decay once per edge, 1.0 at depth zero.
fn path_score(edges: &[Value], path_decay: f64) -> f64 {
    edges.iter().map(edge_confidence).product::<f64>() * path_decay.powi(edges.len() as i32)
}

fn on_path(walk: &Walk, id: &str) -> bool {
    let mut ids = walk.vertices.iter().map(|vertex| vertex.get("_id"));
    ids.any(|on_path| on_path.and_then(Value::as_str) == Some(id))
}

/// The edges of a collection to follow from `current` and where each leads: the
/// outbound ones first, a self-loop once.
fn steps<'a>((edges, direction): &Edges<'a>, current: &str) -> Vec<(&'a Value, &'a str)> {
    let along = |here: &str, there: &str, loops: bool| {
        let ends = edges.iter().filter_map(move |edge| {
            let end = |name| edge.get(name).and_then(Value::as_str);
            let (here, there) = (end(here)?, end(there)?);
            (here == current && (loops || here != there)).then_some((*edge, there))
        });
        ends.collect::<Vec<_>>()
    };
    match direction {
        Direction::Outbound => along("_from", "_to", true),
        Direction::Inbound => along("_to", "_from", true),
        Direction::Any => {
            let mut both = along("_from", "_to", true);
            both.extend(along("_to", "_from", false));
            both
        }
    }
}

fn vertex(dataset: &InMemoryDataset, id: &str) -> Value {
    dataset
        .vertex_by_id(id)
        .unwrap_or_else(|| json!({ "_id": id }))
}
