//! The walk of the in-memory engine. Native walks its own edges, by the same
//! rules and in the same order.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use cognigraph_core::{Direction, TraversalOpts, UniqueVertices};
use serde_json::{Value, json};

use super::run::TraversalHit;
use super::{ExecutionError, InMemoryDataset, shortest};

/// A path on its way through the graph.
pub(super) struct Walk {
    pub current: String,
    vertices: Vec<Value>,
    edges: Vec<Value>,
    /// The product of the edges' confidences.
    confidence: f64,
}

/// One edge on from the end of a walk.
pub(super) struct Step<'a> {
    edge: &'a Value,
    pub to: &'a str,
    pub confidence: f64,
}

impl Walk {
    pub fn from(dataset: &InMemoryDataset, start: &str) -> Self {
        Self {
            current: start.to_string(),
            vertices: vec![vertex(dataset, start)],
            edges: Vec::new(),
            confidence: 1.0,
        }
    }

    /// The edges to follow from here, in order, without the weak ones.
    pub fn steps<'a>(&self, edges: &[Edges<'a>], opts: &TraversalOpts) -> Vec<Step<'a>> {
        let steps = edges.iter().flat_map(|edges| steps(edges, &self.current));
        let steps = steps.map(|(edge, to)| Step {
            edge,
            to,
            confidence: edge_confidence(edge),
        });
        steps
            .filter(|step| {
                opts.min_confidence
                    .is_none_or(|least| step.confidence >= least)
            })
            .collect()
    }

    pub fn then(&self, dataset: &InMemoryDataset, step: &Step) -> Self {
        Self {
            current: step.to.to_string(),
            vertices: [&self.vertices[..], &[vertex(dataset, step.to)]].concat(),
            edges: [&self.edges[..], std::slice::from_ref(step.edge)].concat(),
            confidence: self.confidence * step.confidence,
        }
    }
}

/// The rows of an edge collection in `_key` order, and the direction they are
/// followed in.
pub(super) type Edges<'a> = (Vec<&'a Value>, Direction);

/// The edge collections that `opts` name, in their order.
pub(super) fn edges<'a>(
    dataset: &'a InMemoryDataset,
    opts: &TraversalOpts,
) -> Result<Vec<Edges<'a>>, ExecutionError> {
    let edges = opts.edges.iter().map(|edges| {
        let mut rows: Vec<&Value> = dataset.collection(&edges.collection)?.iter().collect();
        rows.sort_by_key(|edge| edge.get("_key").and_then(Value::as_str));
        Ok((rows, edges.direction))
    });
    edges.collect()
}

/// The paths of a traversal over in-memory edge collections.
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
    match &opts.target {
        Some(target) => shortest::path(dataset, start, target, opts),
        None => walk(dataset, start, opts),
    }
}

/// Breadth-first walk, whatever its target.
pub(super) fn walk(
    dataset: &InMemoryDataset,
    start: &str,
    opts: &TraversalOpts,
) -> Result<Vec<TraversalHit>, ExecutionError> {
    let edges = edges(dataset, opts)?;
    let mut found = Vec::new();
    let mut level = vec![Walk::from(dataset, start)];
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
            for step in walk.steps(&edges, opts) {
                if global {
                    match reached.entry(step.to.to_string()) {
                        Entry::Vacant(entry) => {
                            entry.insert((depth + 1, next.len()));
                        }
                        Entry::Occupied(entry) => {
                            let (at, place) = *entry.get();
                            let confidence = walk.confidence * step.confidence;
                            if at == depth + 1 && confidence > next[place].confidence {
                                next[place] = walk.then(dataset, &step);
                            }
                            continue;
                        }
                    }
                } else if on_path(walk, step.to) {
                    continue;
                }
                next.push(walk.then(dataset, &step));
            }
        }
        level = next;
    }
    Ok(found)
}

pub(super) fn hit(walk: &Walk, path_decay: f64) -> TraversalHit {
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
