//! Which links are read to find the best paths to a target.
//!
//! Links are read around both ends until the paths asked for are among them
//! for certain. Then [`choose`] picks them from what was read. That takes far
//! fewer links than looking for one path after the other in the whole graph,
//! where each search would read much of the same again.

use cognigraph_core::{PathOrder, Result};

use super::shortest_choose::{Among, Unread, choose, is_zero};
use super::shortest_ends::{Front, Rings};
use super::shortest_links::Links;
use super::traversal::{TraversalSource, Way};

/// The paths a search is for.
#[derive(Clone, Copy)]
pub(super) struct Wanted {
    pub start: u32,
    pub target: u32,
    /// How many, at least one.
    pub k: usize,
    /// Over how many edges at most.
    pub most: usize,
    pub order: PathOrder,
    /// Whether the first path is the one that a traversal keeps for the target
    /// when it returns each vertex once. It takes the order of its own.
    pub walked: bool,
}

/// The best paths, each as the numbers of its links.
pub(super) fn best_paths<'a>(
    source: &'a impl TraversalSource,
    links: &mut Links<'a>,
    wanted: &Wanted,
) -> Result<Vec<Vec<u32>>> {
    match wanted.order.by_length() {
        true => by_length(source, links, wanted),
        false => by_score(source, links, wanted),
    }
}

/// When to choose again: after half as many links more, so that all rounds
/// together follow no more links than a few times those of the last one.
#[derive(Default)]
struct Rounds {
    links: usize,
}

impl Rounds {
    fn next(&mut self, links: &Links) -> bool {
        let due = 2 * links.len() >= 3 * self.links;
        if due {
            self.links = links.len();
        }
        due
    }
}

/// The paths with the fewest edges.
fn by_length<'a>(
    source: &'a impl TraversalSource,
    links: &mut Links<'a>,
    wanted: &Wanted,
) -> Result<Vec<Vec<u32>>> {
    let mut rings = Rings::new(source, links, wanted)?;
    let mut rounds = Rounds::default();
    let mut among = Among::everything(wanted);
    for length in 1..=wanted.most {
        rings.grow(source, links, wanted)?;
        if rings.meet && length < wanted.most && rounds.next(links) {
            among.most = length;
            let found = choose(links, wanted, &among)?;
            // The first one was found among the shortest and stays the first.
            among.first = found.first().cloned();
            if found.len() == wanted.k {
                return Ok(found);
            }
        }
        if length == wanted.most || !rings.look_ahead(source, links)? {
            break;
        }
    }
    if !rings.meet {
        return Ok(Vec::new());
    }
    among.most = wanted.most;
    choose(links, wanted, &among)
}

/// Whether there is a path at all.
fn connected<'a>(
    source: &'a impl TraversalSource,
    links: &mut Links<'a>,
    wanted: &Wanted,
) -> Result<bool> {
    let mut rings = Rings::new(source, links, wanted)?;
    for length in 1..=wanted.most {
        rings.grow(source, links, wanted)?;
        if rings.meet || length == wanted.most || !rings.look_ahead(source, links)? {
            break;
        }
    }
    Ok(rings.meet)
}

/// The paths with the best scores: the links that lose the least of a score
/// are followed first, at both ends.
fn by_score<'a>(
    source: &'a impl TraversalSource,
    links: &mut Links<'a>,
    wanted: &Wanted,
) -> Result<Vec<Vec<u32>>> {
    // That there is no path is found out sooner this way.
    if !connected(source, links, wanted)? {
        return Ok(Vec::new());
    }
    let mut near = Front::new(wanted.start, wanted.target, Way::Forwards);
    let mut far = Front::new(wanted.target, wanted.start, Way::Backwards);
    let mut rounds = Rounds::default();
    let mut reached = Vec::new();
    // The best score of a connection found so far. A guess when to choose, no
    // more: the connection may have too many edges.
    let mut known = 0.0f64;
    let step = wanted.order.factor(1.0);
    loop {
        let (Some(a), Some(b)) = (near.next(wanted.most), far.next(wanted.most)) else {
            // One end has nothing left, so every path was read.
            return choose(links, wanted, &Among::everything(wanted));
        };
        // A path with a link that was not read leaves what was read around the
        // start by one step at least, and enters what was read around the
        // target. So it has no better score than this.
        let unread = a.score * b.score * step;
        if unread == 0.0 || unread <= known * (1.0 + 1e-9) && rounds.next(links) {
            let rest = Unread {
                score: unread,
                near: &near,
                next: a.score,
            };
            let among = Among {
                unread: Some(rest),
                ..Among::everything(wanted)
            };
            let found = choose(links, wanted, &among)?;
            if found.len() == wanted.k && rest.come_after(links, wanted.order, &found) {
                return Ok(found);
            }
            if unread == 0.0 {
                return with_zeros(source, links, wanted, found);
            }
        }
        let (ahead, behind) = (
            near.done + links.count(source, a.vertex, Way::Forwards)?,
            far.done + links.count(source, b.vertex, Way::Backwards)?,
        );
        let front = match ahead <= behind {
            true => &mut near,
            false => &mut far,
        };
        front.follow(source, links, wanted.order, &mut reached)?;
        for vertex in reached.drain(..) {
            if let (Some(near), Some(far)) = (near.score(vertex), far.score(vertex)) {
                known = known.max(near * far);
            }
        }
    }
}

/// All paths with a score above 0, which are too few, and those of score 0
/// after them: the shortest first, which need not read all that is in reach.
fn with_zeros<'a>(
    source: &'a impl TraversalSource,
    links: &mut Links<'a>,
    wanted: &Wanted,
    mut found: Vec<Vec<u32>>,
) -> Result<Vec<Vec<u32>>> {
    let wanted = Wanted {
        order: wanted.order.among_equal_scores(),
        ..*wanted
    };
    let shortest = by_length(source, links, &wanted)?;
    let zeros = shortest
        .into_iter()
        .filter(|path| is_zero(links, wanted.order, path));
    found.extend(zeros);
    found.truncate(wanted.k);
    Ok(found)
}
