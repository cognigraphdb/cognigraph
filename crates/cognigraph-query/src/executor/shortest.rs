//! The best paths to a target in the in-memory engine: all paths there are,
//! put in order. Native finds the same ones without following every path.

use cognigraph_core::{
    PathOrder, PathTarget, PathWorth, PreferredPath, TraversalOpts, UniqueVertices,
};
use serde_json::Value;

use super::run::TraversalHit;
use super::traversal::{edge_confidence, walk};
use super::{ExecutionError, InMemoryDataset};

/// The paths from `start` to `target` that `opts` ask for, the best first.
pub(super) fn paths(
    dataset: &InMemoryDataset,
    start: &str,
    target: &PathTarget,
    opts: &TraversalOpts,
) -> Result<Vec<TraversalHit>, ExecutionError> {
    let to_target = |unique_vertices| {
        let opts = TraversalOpts {
            unique_vertices,
            ..opts.clone()
        };
        let mut found = walk(dataset, start, &opts)?;
        found.retain(|hit| hit.vertex.get("_id").and_then(Value::as_str) == Some(&target.vertex));
        Ok::<_, ExecutionError>(found)
    };
    // The path with the fewest edges is the one that a walk to every vertex
    // keeps for this one, which need not be the first of equal ones.
    let first = match target.prefer {
        PreferredPath::Steps => to_target(UniqueVertices::Global)?.pop(),
        PreferredPath::Score => None,
    };
    if first.is_some() && target.k == 1 {
        return Ok(first.into_iter().collect());
    }
    let order = PathOrder::of(opts);
    let mut others: Vec<_> = to_target(UniqueVertices::Path)?
        .into_iter()
        .filter(|hit| first.as_ref().is_none_or(|first| ids(hit) != ids(first)))
        .map(|hit| (place(order, &hit), hit))
        .collect();
    let mut best = Vec::from_iter(first);
    while best.len() < target.k && !others.is_empty() {
        // The list is in the order of a traversal, so of equal ones the first
        // comes first. It is not sorted: scores count as equal when they are
        // close, and a sort relies on more.
        let next = (1..others.len()).fold(0, |best, at| {
            match order.compare(others[at].0, others[best].0).is_lt() {
                true => at,
                false => best,
            }
        });
        best.push(others.remove(next).1);
    }
    Ok(best)
}

fn edges(hit: &TraversalHit) -> &[Value] {
    let edges = hit.path.as_ref().and_then(|path| path["edges"].as_array());
    edges.map_or(&[], Vec::as_slice)
}

fn ids(hit: &TraversalHit) -> Vec<Option<&Value>> {
    edges(hit).iter().map(|edge| edge.get("_id")).collect()
}

/// What decides about the order: what the path is worth, and its length.
fn place(order: PathOrder, hit: &TraversalHit) -> (PathWorth, usize) {
    let edges = edges(hit);
    let factors = edges.iter().map(|edge| order.factor(edge_confidence(edge)));
    (factors.fold(PathWorth::START, PathWorth::then), edges.len())
}
