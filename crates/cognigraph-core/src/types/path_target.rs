//! The target of a traversal: with one it gives the shortest path from its
//! start, or the best few, and not every path.

use serde::{Deserialize, Serialize};

use super::graph::{one_of, ways_to_follow_less};
use super::{TraversalOpts, UniqueVertices, check_traversal_depths};
use crate::{CogniGraphError, Result};

/// The most edges a path to a target may have. The search follows edges and
/// not paths, so it can look much further than a traversal without a target.
pub const MAX_SHORTEST_PATH_DEPTH: u32 = 100;

/// The most paths to a target that a traversal gives.
pub const MAX_SHORTEST_PATHS: usize = 100;

/// The most edges one search for a path to a target may look at, counting one
/// more for each list of edges it looks up: every vertex has one for each edge
/// collection and direction. A backend cannot interrupt a search, and may keep
/// writers waiting while it runs.
pub const MAX_SHORTEST_PATH_LINKS: usize = 250_000;

/// Which of the paths to a target is the shortest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreferredPath {
    /// The one with the fewest edges and, of those, the highest product of
    /// edge confidences: the path [`UniqueVertices::Global`] keeps for the
    /// target.
    #[default]
    Steps,
    /// The one with the highest score. For this comparison a confidence above
    /// 1 counts as 1 and one below 0 as 0: a detour never raises a score. Of
    /// equal scores, as [`is_better_score`](super::is_better_score) tells them
    /// apart, the one with the fewest edges.
    Score,
}

/// Where a traversal leads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathTarget {
    /// The `_id` of the vertex.
    pub vertex: String,
    #[serde(default)]
    pub prefer: PreferredPath,
    /// How many paths to return, the best first: every one without a repeated
    /// vertex, and different from the others by an edge at least. The first is
    /// the one returned when only one is asked for. The others come in the
    /// order of [`PathOrder`](super::PathOrder).
    #[serde(default = "one_path")]
    pub k: usize,
}

fn one_path() -> usize {
    1
}

/// The target of a call over HTTP or in Lua, from its options as they were
/// given.
pub fn path_target(
    vertex: Option<String>,
    prefer: Option<PreferredPath>,
    k: Option<usize>,
    unique: Option<UniqueVertices>,
) -> Result<Option<PathTarget>> {
    let refused = |message: &str| Err(CogniGraphError::ValidationError(message.into()));
    match vertex {
        Some(_) if unique.is_some() => refused(
            "`unique_vertices` does not go with a `target_vertex`: `k` says how many paths to it are returned",
        ),
        Some(vertex) => Ok(Some(PathTarget {
            vertex,
            prefer: prefer.unwrap_or_default(),
            k: k.unwrap_or_else(one_path),
        })),
        None if prefer.is_some() => refused(
            "`prefer` needs a `target_vertex`: it says which of the paths to it is returned",
        ),
        None if k.is_some() => {
            refused("`k` needs a `target_vertex`: it says how many paths to it are returned")
        }
        None => Ok(None),
    }
}

/// The greatest depth of a call that gives none. With a target it is the
/// maximum, so that no path is missed for a default.
pub fn default_traversal_depth(target: Option<&PathTarget>) -> u32 {
    match target {
        Some(_) => MAX_SHORTEST_PATH_DEPTH,
        None => 3,
    }
}

/// Refuse options that a traversal cannot answer: a range of depths outside
/// its limits, and a decay with which a detour would raise the score that is
/// looked for.
pub fn check_traversal_opts(opts: &TraversalOpts) -> Result<()> {
    let TraversalOpts {
        min_depth,
        max_depth,
        path_decay,
        ..
    } = opts;
    let Some(target) = &opts.target else {
        return check_traversal_depths(*min_depth, *max_depth);
    };
    let message = if !(1..=MAX_SHORTEST_PATHS).contains(&target.k) {
        format!(
            "`k` is {}; from 1 to {MAX_SHORTEST_PATHS} paths can be asked for",
            target.k
        )
    } else if *max_depth > MAX_SHORTEST_PATH_DEPTH {
        format!(
            "`max_depth` is {max_depth}; the maximum with a target is {MAX_SHORTEST_PATH_DEPTH}"
        )
    } else if *min_depth > 1 {
        format!(
            "`min_depth` is {min_depth}; with a target it is 0 or 1, because the shortest path \
             has no least length"
        )
    } else if min_depth > max_depth {
        return check_traversal_depths(*min_depth, *max_depth);
    } else if target.prefer == PreferredPath::Score && !(0.0..=1.0).contains(path_decay) {
        format!(
            "`path_decay` is {path_decay}; to prefer the best score it has to be between 0 and 1, \
             or a detour would raise the score"
        )
    } else {
        return Ok(());
    };
    Err(CogniGraphError::ValidationError(message))
}

/// The error a backend returns when a search for a path to the target of
/// `opts` would pass [`MAX_SHORTEST_PATH_LINKS`].
pub fn shortest_path_budget_exceeded(start_vertex: &str, opts: &TraversalOpts) -> CogniGraphError {
    let target = opts.target.as_ref().map_or("", |target| &target.vertex);
    let by_score = opts.target.as_ref().map(|target| target.prefer) == Some(PreferredPath::Score);
    let mut ways = ways_to_follow_less(opts);
    // The edges that a minimum confidence leaves out are looked at like any
    // other. What it saves lies behind them.
    if opts.max_depth > 1 {
        ways.push(match opts.min_confidence {
            Some(_) => "raise the minimum confidence",
            None => "set a minimum confidence",
        });
    }
    if by_score {
        ways.push("set `prefer` to \"steps\"");
    }
    if ways.is_empty() {
        ways.push("both have too many edges");
    }
    CogniGraphError::ValidationError(format!(
        "the search for a path from `{start_vertex}` to `{target}` has to look at more than \
         {MAX_SHORTEST_PATH_LINKS} links; {}",
        one_of(ways)
    ))
}
