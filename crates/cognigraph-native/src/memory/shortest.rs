//! The shortest path from one vertex to another, for a traversal with a
//! target.
//!
//! The search runs on the edge indexes alone and reads the documents of the
//! path it found. The path with the fewest edges is looked for from both ends,
//! see [`fewest_edges`]. The one with the best score is looked for from the
//! start: levels are expanded, and a vertex is followed again when more edges
//! reach it with a better score. The path with the fewest edges is found first
//! for it too: without one there is no path, and nothing is followed that
//! could not be better.

use std::collections::HashMap;
use std::sync::Arc;

use cognigraph_core::{
    MAX_SHORTEST_PATH_LINKS, MAX_TRAVERSAL_BYTES, PathTarget, PreferredPath, Result, TraversalOpts,
    TraversalPath, is_better_score, shortest_path_budget_exceeded, traversal_bytes_exceeded,
};
use serde_json::Value;

use super::helpers::confidence;
use super::shortest_sides::fewest_edges;
use super::traversal::{Step, TraversalSource, Way, edge_document, links, lists, steps};

/// The edges of a path from its start, each with the vertex it leads to.
pub(super) type Route<'a> = Vec<(Step<'a>, &'a str)>;

/// The path from `start` to `target` that `opts` ask for, if there is one.
pub(super) fn path<'a>(
    source: &'a impl TraversalSource,
    start: &'a str,
    target: &'a PathTarget,
    opts: &'a TraversalOpts,
) -> Result<Option<TraversalPath>> {
    let route = if start == target.vertex {
        (opts.min_depth == 0).then(Vec::new)
    } else {
        let mut work = Work {
            start,
            opts,
            lists: lists(opts, Way::Forwards).count(),
            done: 0,
        };
        let shortest = fewest_edges(source, start, &target.vertex, &mut work)?;
        match (shortest, target.prefer) {
            (Some(shortest), PreferredPath::Score) => {
                best_score(source, start, &target.vertex, &shortest, &mut work)?
            }
            (shortest, _) => shortest,
        }
    };
    route
        .map(|route| read(source, start, &route, opts))
        .transpose()
}

/// How much one search may do.
fn allowed() -> usize {
    #[cfg(test)]
    if let Some(allowed) = ALLOWED.get() {
        return allowed;
    }
    MAX_SHORTEST_PATH_LINKS
}

#[cfg(test)]
thread_local! {
    /// How much a search of this thread may do, when not
    /// [`MAX_SHORTEST_PATH_LINKS`].
    pub(super) static ALLOWED: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// What a search has done so far. A link that it looks at counts, and so does
/// every list of links it looks up, or a search over many edge collections
/// would take many times as long within the same limit.
pub(super) struct Work<'a> {
    start: &'a str,
    pub(super) opts: &'a TraversalOpts,
    /// How many lists of links each vertex has.
    lists: usize,
    done: usize,
}

impl Work<'_> {
    /// Count what is about to be done.
    pub(super) fn add(&mut self, steps: usize) -> Result<()> {
        self.done = self.done.saturating_add(steps);
        match self.done > allowed() {
            true => Err(shortest_path_budget_exceeded(self.start, self.opts)),
            false => Ok(()),
        }
    }

    /// Look up how many links a path can take at `vertex`.
    pub(super) fn links(
        &mut self,
        source: &impl TraversalSource,
        vertex: &str,
        way: Way,
    ) -> Result<usize> {
        self.add(self.lists)?;
        Ok(links(source, vertex, self.opts, way))
    }
}

/// A vertex that the search by score has reached over a number of edges.
struct Reached<'a> {
    vertex: &'a str,
    parent: usize,
    edge: Option<Step<'a>>,
    value: f64,
}

/// What a path is worth with `step` at its end.
fn worth(value: f64, step: &Step, opts: &TraversalOpts) -> f64 {
    value * step.edge.confidence.clamp(0.0, 1.0) * opts.path_decay
}

/// The path with the best score from `start` to `target`, another vertex,
/// where `shortest` is one with the fewest edges.
fn best_score<'a>(
    source: &'a impl TraversalSource,
    start: &'a str,
    target: &str,
    shortest: &Route,
    work: &mut Work,
) -> Result<Option<Route<'a>>> {
    let opts = work.opts;
    let at_least = shortest
        .iter()
        .fold(1.0, |value, (step, _)| worth(value, step, opts));
    let mut reached = vec![Reached {
        vertex: start,
        parent: 0,
        edge: None,
        value: 1.0,
    }];
    // Where each vertex was reached with its best score.
    let mut best = HashMap::from([(start, 0)]);
    let mut found: Option<Reached> = None;
    let mut level = vec![0];
    for _ in 0..opts.max_depth {
        let next_level = reached.len();
        for at in level {
            let Reached { vertex, value, .. } = reached[at];
            // No edge raises a score, so this is the most that can follow.
            let most = value * opts.path_decay;
            let beaten = |found: &Reached| !is_better_score(most, found.value);
            if is_better_score(at_least, most) || found.as_ref().is_some_and(beaten) {
                continue;
            }
            let ahead = work.links(source, vertex, Way::Forwards)?;
            work.add(ahead)?;
            for step in steps(source, vertex, opts, Way::Forwards) {
                let next = Reached {
                    vertex: step.vertex,
                    parent: at,
                    edge: Some(step),
                    value: worth(value, &step, opts),
                };
                let better = |known: &Reached| is_better_score(next.value, known.value);
                if next.vertex == target {
                    if found.as_ref().is_none_or(better) {
                        found = Some(next);
                    }
                } else if best.get(next.vertex).is_none_or(|at| better(&reached[*at])) {
                    best.insert(next.vertex, reached.len());
                    reached.push(next);
                }
            }
        }
        // Of the ways to a vertex over as many edges only the best is
        // followed. It is known now, and not while the next level is looked
        // for: a better way over one more edge replaces this one in `best`,
        // but may be too long to go on from.
        level = (next_level..reached.len())
            .filter(|at| best[reached[*at].vertex] == *at)
            .collect();
    }
    Ok(found.map(|found| {
        let mut route = Vec::new();
        let mut at = &found;
        while let Some(edge) = at.edge {
            route.push((edge, at.vertex));
            at = &reached[at.parent];
        }
        route.reverse();
        route
    }))
}

/// The path with its documents.
fn read(
    source: &impl TraversalSource,
    start: &str,
    route: &Route,
    opts: &TraversalOpts,
) -> Result<TraversalPath> {
    let mut bytes = 0usize;
    let mut take = |document: Arc<Value>| {
        bytes = bytes.saturating_add(cognigraph_core::json_text_len(&document));
        match bytes > MAX_TRAVERSAL_BYTES {
            true => Err(traversal_bytes_exceeded(start, opts)),
            false => Ok(document),
        }
    };
    let mut vertices = vec![take(source.vertex(start)?)?];
    let mut edges = Vec::with_capacity(route.len());
    for (edge, vertex) in route {
        edges.push(take(edge_document(source, edge.id(), opts)?)?);
        vertices.push(take(source.vertex(vertex)?)?);
    }
    let depth = edges.len();
    let score = edges.iter().map(|edge| confidence(edge)).product::<f64>()
        * opts.path_decay.powi(depth as i32);
    Ok(TraversalPath {
        vertices,
        edges,
        depth,
        score,
    })
}
