//! What a search for the paths to a target knows around each of the two ends:
//! whole levels of vertices for the paths with the fewest edges ([`Rings`]), or
//! the ways with the best scores ([`Front`]).

use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;

use cognigraph_core::{PathOrder, Result};

use super::shortest_gather::Wanted;
use super::shortest_links::Links;
use super::traversal::{TraversalSource, Way};

/// What has been met from one end, whole levels of vertices.
struct Ring {
    way: Way,
    level: Vec<u32>,
    met: Vec<bool>,
    /// How many links the last level has to read.
    ahead: usize,
}

pub(super) struct Rings {
    near: Ring,
    far: Ring,
    /// Whether they have a vertex in common.
    pub meet: bool,
}

impl Rings {
    pub fn new<'a>(
        source: &'a impl TraversalSource,
        links: &mut Links<'a>,
        wanted: &Wanted,
    ) -> Result<Self> {
        let mut ring = |end: u32, way| -> Result<Ring> {
            let mut ring = Ring {
                way,
                level: vec![end],
                met: Vec::new(),
                ahead: links.count(source, end, way)?,
            };
            ring.meets(end);
            Ok(ring)
        };
        Ok(Self {
            near: ring(wanted.start, Way::Forwards)?,
            far: ring(wanted.target, Way::Backwards)?,
            meet: false,
        })
    }

    /// Read the links of the last level at the end that has fewer of them.
    /// After `n` times every path over `n` edges is among the links read.
    pub fn grow<'a>(
        &mut self,
        source: &'a impl TraversalSource,
        links: &mut Links<'a>,
        wanted: &Wanted,
    ) -> Result<()> {
        let (ring, other, other_end) = match self.near.ahead <= self.far.ahead {
            true => (&mut self.near, &self.far, wanted.target),
            false => (&mut self.far, &self.near, wanted.start),
        };
        for vertex in std::mem::take(&mut ring.level) {
            links.open(source, vertex, ring.way)?;
            for link in links.at(vertex, ring.way) {
                let next = links.beyond(link, ring.way);
                if ring.meets(next) {
                    self.meet |= other.has_met(next);
                    // No path goes on from there.
                    if next != other_end {
                        ring.level.push(next);
                    }
                }
            }
        }
        ring.ahead = 0;
        Ok(())
    }

    /// Look up how many links the new level has. Not before it is known that
    /// they are needed: behind a hub that is most of the work. False when one
    /// end has no more, so that every path there is has been read.
    pub fn look_ahead(&mut self, source: &impl TraversalSource, links: &mut Links) -> Result<bool> {
        for ring in [&mut self.near, &mut self.far] {
            if ring.ahead == 0 {
                for vertex in &ring.level {
                    ring.ahead += links.count(source, *vertex, ring.way)?;
                }
            }
        }
        Ok(self.near.ahead > 0 && self.far.ahead > 0)
    }
}

impl Ring {
    fn has_met(&self, vertex: u32) -> bool {
        self.met.get(vertex as usize).is_some_and(|met| *met)
    }

    /// True the first time.
    fn meets(&mut self, vertex: u32) -> bool {
        !std::mem::replace(at_mut(&mut self.met, vertex, false), true)
    }
}

/// The place of `vertex` in a list that grows with the vertices met.
fn at_mut<T: Clone>(list: &mut Vec<T>, vertex: u32, none: T) -> &mut T {
    let at = vertex as usize;
    if at >= list.len() {
        list.resize(at + 1, none);
    }
    &mut list[at]
}

/// A way from one end to a vertex.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Label {
    /// Its score, as [`PathOrder`] compares it.
    pub score: f64,
    len: u32,
    pub vertex: u32,
}

impl Eq for Label {}

impl Ord for Label {
    fn cmp(&self, other: &Self) -> Ordering {
        let rest = |label: &Self| (Reverse(label.len), Reverse(label.vertex));
        let score = self.score.total_cmp(&other.score);
        score.then_with(|| rest(self).cmp(&rest(other)))
    }
}

impl PartialOrd for Label {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// How a vertex was reached from one end.
#[derive(Clone, Copy)]
struct Reached {
    /// The best score, below 0 when no way led there yet, and its edges.
    score: f64,
    len: u32,
    /// Over how many edges the shortest way led that was followed from here.
    /// A vertex is followed again only when fewer edges reach it: with a worse
    /// score, but it may go further.
    followed: u32,
}

impl Reached {
    const NOT_YET: Self = Self {
        score: -1.0,
        len: u32::MAX,
        followed: u32::MAX,
    };
}

/// The ways from one end, the best score first.
pub(super) struct Front {
    way: Way,
    /// No path goes on from the other end.
    other_end: u32,
    ways: BinaryHeap<Label>,
    /// By the number of the vertex.
    reached: Vec<Reached>,
    /// How many links were looked at here.
    pub done: usize,
}

impl Front {
    pub fn new(end: u32, other_end: u32, way: Way) -> Self {
        let label = Label {
            score: 1.0,
            len: 0,
            vertex: end,
        };
        let mut reached = Vec::new();
        let at_end = at_mut(&mut reached, end, Reached::NOT_YET);
        (at_end.score, at_end.len) = (label.score, label.len);
        Self {
            way,
            other_end,
            ways: BinaryHeap::from([label]),
            reached,
            done: 0,
        }
    }

    /// The best score that `vertex` was reached with.
    pub fn score(&self, vertex: u32) -> Option<f64> {
        let reached = self.reached.get(vertex as usize)?;
        Some(reached.score).filter(|score| *score >= 0.0)
    }

    /// The best way that is still to be followed.
    pub fn next(&mut self, most: usize) -> Option<Label> {
        while let Some(label) = self.ways.peek().copied() {
            let followed = self.reached[label.vertex as usize].followed;
            if (label.len as usize) < most && label.len < followed {
                return Some(label);
            }
            self.ways.pop();
        }
        None
    }

    /// Follow the way that [`Front::next`] gave, and put every vertex with a
    /// new way to it on the list `reached`.
    pub fn follow<'a>(
        &mut self,
        source: &'a impl TraversalSource,
        links: &mut Links<'a>,
        order: PathOrder,
        reached: &mut Vec<u32>,
    ) -> Result<()> {
        let Some(from) = self.ways.pop() else {
            return Ok(());
        };
        self.reached[from.vertex as usize].followed = from.len;
        match links.is_open(from.vertex, self.way) {
            true => links.again(links.kept(from.vertex, self.way))?,
            false => links.open(source, from.vertex, self.way)?,
        }
        self.done += 1 + links.kept(from.vertex, self.way);
        for link in links.at(from.vertex, self.way) {
            let factor = order.factor(links.link(link).step.edge.confidence);
            let label = Label {
                score: from.score * factor,
                len: from.len + 1,
                vertex: links.beyond(link, self.way),
            };
            let known = at_mut(&mut self.reached, label.vertex, Reached::NOT_YET);
            if known.followed <= label.len {
                continue;
            }
            if known.score < label.score {
                (known.score, known.len) = (label.score, label.len);
            } else if known.len <= label.len {
                continue;
            }
            reached.push(label.vertex);
            if label.vertex != self.other_end {
                self.ways.push(label);
            }
        }
        Ok(())
    }
}
