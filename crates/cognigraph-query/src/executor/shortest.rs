//! The shortest path to a target in the in-memory engine. Native finds the
//! same one without following every edge.

use std::collections::HashMap;

use cognigraph_core::{PathTarget, PreferredPath, TraversalOpts, UniqueVertices, is_better_score};
use serde_json::Value;

use super::run::TraversalHit;
use super::traversal::{Edges, Walk, edges, hit, walk};
use super::{ExecutionError, InMemoryDataset};

/// The path from `start` to `target` that `opts` ask for, or nothing.
pub(super) fn path(
    dataset: &InMemoryDataset,
    start: &str,
    target: &PathTarget,
    opts: &TraversalOpts,
) -> Result<Vec<TraversalHit>, ExecutionError> {
    if start == target.vertex || target.prefer == PreferredPath::Steps {
        // The path with the fewest edges is the one that a walk to every
        // vertex keeps for this one.
        let opts = TraversalOpts {
            unique_vertices: UniqueVertices::Global,
            ..opts.clone()
        };
        let mut found = walk(dataset, start, &opts)?;
        found.retain(|hit| hit.vertex.get("_id").and_then(Value::as_str) == Some(&target.vertex));
        return Ok(found);
    }
    let edges = edges(dataset, opts)?;
    let best = best_score(dataset, &edges, start, &target.vertex, opts);
    Ok(best.iter().map(|walk| hit(walk, opts.path_decay)).collect())
}

/// Of the paths to `target`, another vertex than `start`, the one of the
/// highest score, of equal ones that with the fewest edges and of those the
/// first. A confidence counts between 0 and 1, so no way round is better.
fn best_score(
    dataset: &InMemoryDataset,
    edges: &[Edges],
    start: &str,
    target: &str,
    opts: &TraversalOpts,
) -> Option<Walk> {
    let mut level = vec![(1.0, Walk::from(dataset, start))];
    let mut best: HashMap<String, f64> = HashMap::from([(start.to_string(), 1.0)]);
    let mut found = None;
    for _ in 0..opts.max_depth {
        let mut next: Vec<(f64, Walk)> = Vec::new();
        for (value, walk) in &level {
            for step in walk.steps(edges, opts) {
                let value = value * step.confidence.clamp(0.0, 1.0) * opts.path_decay;
                if best
                    .get(step.to)
                    .is_none_or(|known| is_better_score(value, *known))
                {
                    best.insert(step.to.to_string(), value);
                    next.push((value, walk.then(dataset, &step)));
                }
            }
        }
        // Of the ways to a vertex over as many edges the last one is the best.
        next.retain(|(value, walk)| best[&walk.current] == *value);
        // One to the target ends there, and is better than any before it.
        let there = next.iter().position(|(_, walk)| walk.current == target);
        found = there.map(|at| next.remove(at).1).or(found);
        level = next;
    }
    found
}
