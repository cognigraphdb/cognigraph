//! The order of the paths to a target: which one is the best, and which comes
//! after it.

use std::cmp::Ordering;

use super::{PreferredPath, TraversalOpts};

/// Is the score `new` better than the score `known`? Not when they differ by no
/// more than rounding: the same numbers multiplied in another order can end in
/// other last digits. Over 100 edges that is 4 parts in 10^14 at most.
pub fn is_better_score(new: f64, known: f64) -> bool {
    new > known * (1.0 + 1e-13)
}

/// What every edge takes off a score when paths are compared by it: more than
/// rounding can add, so that of equal scores the one over fewer edges is the
/// better one. A search can then stop at a path that is better than all it has
/// not read, and need not ask how long those are.
const EDGE: f64 = 1.0 - 5e-13;

/// What the edges of a path are worth together, when paths are compared.
///
/// An edge that counts as 0 is counted and not multiplied. A product of 0 would
/// make every path over such an edge as good as any other, and the better of
/// two ways to a vertex could then lose behind it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathWorth {
    zeros: u32,
    product: f64,
}

impl PathWorth {
    /// That of a path without edges.
    pub const START: Self = Self {
        zeros: 0,
        product: 1.0,
    };

    /// With one more edge, of the [factor](PathOrder::factor) given.
    pub fn then(self, factor: f64) -> Self {
        match factor == 0.0 {
            true => Self {
                zeros: self.zeros + 1,
                ..self
            },
            false => Self {
                product: self.product * factor,
                ..self
            },
        }
    }

    /// The product of all factors.
    pub fn score(self) -> f64 {
        match self.zeros {
            0 => self.product,
            _ => 0.0,
        }
    }

    /// Of two paths with as many edges.
    fn compare(self, other: Self) -> Ordering {
        let better = |one: f64, other: f64| is_better_score(one, other);
        self.zeros.cmp(&other.zeros).then_with(|| {
            better(other.product, self.product).cmp(&better(self.product, other.product))
        })
    }
}

/// How the traversal of some options orders the paths to its target.
#[derive(Debug, Clone, Copy)]
pub struct PathOrder {
    by_score: bool,
    by_length: bool,
    decay: f64,
}

impl PathOrder {
    pub fn of(opts: &TraversalOpts) -> Self {
        let prefer = opts.target.as_ref().map(|target| target.prefer);
        let by_score = prefer == Some(PreferredPath::Score);
        Self {
            by_score,
            // A step that leaves nothing of a score makes all of them 0.
            by_length: !by_score || opts.path_decay == 0.0,
            decay: opts.path_decay,
        }
    }

    /// Whether every edge more makes a path come later.
    pub fn by_length(self) -> bool {
        self.by_length
    }

    /// The order of paths that are known to have equal scores.
    pub fn among_equal_scores(self) -> Self {
        Self {
            by_length: true,
            ..self
        }
    }

    /// What an edge of this confidence counts as. By score that is always less
    /// than 1, so a detour raises none.
    pub fn factor(self, confidence: f64) -> f64 {
        match self.by_score {
            true => confidence.clamp(0.0, 1.0) * self.decay * EDGE,
            false => confidence.max(0.0),
        }
    }

    /// Which of two paths, each with its number of edges, comes first. Equal
    /// ones come in the order in which a traversal lists them.
    pub fn compare(self, one: (PathWorth, usize), other: (PathWorth, usize)) -> Ordering {
        let score = match self.by_length {
            true => Ordering::Equal,
            false => {
                let (one, other) = (one.0.score(), other.0.score());
                is_better_score(other, one).cmp(&is_better_score(one, other))
            }
        };
        score
            .then_with(|| one.1.cmp(&other.1))
            .then_with(|| one.0.compare(other.0))
    }
}
