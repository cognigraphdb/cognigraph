//! What is still possible from each vertex among the links that a search for
//! the paths to a target has read: which of them a path can take, and what it
//! can become at best.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};

use cognigraph_core::PathOrder;

use super::shortest_choose::{Among, Unread};
use super::shortest_gather::Wanted;
use super::shortest_links::Links;
use super::traversal::Way;

/// What a path can still be from each vertex on.
pub(super) enum Left {
    /// Over how many edges at least; [`NEVER`] when none leads to the target.
    Edges(Vec<usize>),
    /// With what score at most; below 0 when none leads there.
    Score(Vec<f64>),
}

pub(super) const NEVER: usize = usize::MAX;

impl Left {
    /// With it the links from each vertex that a path can take, in the order
    /// of a traversal. `None` when no path leads from the start to the target.
    pub fn of(links: &Links, wanted: &Wanted, among: &Among) -> Option<(Self, Vec<Vec<u32>>)> {
        let (start, target) = (wanted.start, wanted.target);
        let mut useful = vec![Vec::new(); links.vertices()];
        let mut keep = |link: u32, is_useful: bool| {
            if is_useful {
                useful[links.link(link).from as usize].push(link);
            }
            is_useful
        };
        // First what is left from each vertex on, then from the start only
        // over links that a path can take.
        let left = if wanted.order.by_length() {
            let left = fewest_edges(links, target, Way::Backwards, |_, _| true);
            if left[start as usize] == NEVER {
                return None;
            }
            fewest_edges(links, start, Way::Forwards, |link, before| {
                let after = left[links.link(link).to as usize];
                keep(link, after != NEVER && before + 1 + after <= among.most)
            });
            Left::Edges(left)
        } else {
            let left = best_scores(links, target, Way::Backwards, wanted.order, |link, rest| {
                let from = links.link(link).from;
                let better = |unread: Unread| unread.is_worse_than(from, rest);
                among.unread.is_none_or(better)
            });
            if left[start as usize] < 0.0 {
                return None;
            }
            best_scores(links, start, Way::Forwards, wanted.order, |link, so_far| {
                let after = left[links.link(link).to as usize];
                // A little more than rounding can take away.
                let most = so_far * after * (1.0 + 1e-9);
                let enough = among.unread.is_none_or(|unread| most > unread.score);
                keep(link, after >= 0.0 && enough)
            });
            Left::Score(left)
        };
        for from_vertex in &mut useful {
            from_vertex.sort_unstable_by_key(|link| links.link(*link).step.order());
        }
        Some((left, useful))
    }
}

/// The fewest edges between `end` and each vertex over the links that `takes`
/// lets through, which is told how many edges lead there.
fn fewest_edges(
    links: &Links,
    end: u32,
    way: Way,
    mut takes: impl FnMut(u32, usize) -> bool,
) -> Vec<usize> {
    let mut fewest = vec![NEVER; links.vertices()];
    fewest[end as usize] = 0;
    let mut waiting = VecDeque::from([end]);
    while let Some(vertex) = waiting.pop_front() {
        let edges = fewest[vertex as usize];
        for link in links.at(vertex, way) {
            if !takes(link, edges) {
                continue;
            }
            let next = links.beyond(link, way);
            if fewest[next as usize] == NEVER {
                fewest[next as usize] = edges + 1;
                waiting.push_back(next);
            }
        }
    }
    fewest
}

/// A score that a vertex was reached with, the best first.
#[derive(PartialEq)]
struct Scored(f64, u32);

impl Eq for Scored {}

impl Ord for Scored {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0).then(self.1.cmp(&other.1))
    }
}

impl PartialOrd for Scored {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The best score between `end` and each vertex over the links that `takes`
/// lets through, which is told the score with the link; -1 where none leads.
fn best_scores(
    links: &Links,
    end: u32,
    way: Way,
    order: PathOrder,
    mut takes: impl FnMut(u32, f64) -> bool,
) -> Vec<f64> {
    let mut best = vec![-1.0; links.vertices()];
    best[end as usize] = 1.0;
    let mut waiting = BinaryHeap::from([Scored(1.0, end)]);
    while let Some(Scored(score, vertex)) = waiting.pop() {
        // It was reached with a better one, and followed with that.
        if score < best[vertex as usize] {
            continue;
        }
        for link in links.at(vertex, way) {
            let score = score * order.factor(links.link(link).step.edge.confidence);
            if !takes(link, score) {
                continue;
            }
            let next = links.beyond(link, way);
            if score > best[next as usize] {
                best[next as usize] = score;
                waiting.push(Scored(score, next));
            }
        }
    }
    best
}
