//! The search for the path with the fewest edges. Whole levels are expanded
//! from both ends, always at the end with fewer links to look at, until they
//! meet. The links that lie on a shortest path are then followed once more in
//! the order of the walk, which chooses between them as
//! [`UniqueVertices::Global`] does.
//!
//! [`UniqueVertices::Global`]: cognigraph_core::UniqueVertices::Global

use std::collections::HashMap;

use cognigraph_core::Result;

use super::shortest::{Route, Work};
use super::traversal::{Step, TraversalSource, Way, steps};

/// The path with the fewest edges from `start` to `target`, another vertex.
pub(super) fn fewest_edges<'a>(
    source: &'a impl TraversalSource,
    start: &'a str,
    target: &'a str,
    work: &mut Work,
) -> Result<Option<Route<'a>>> {
    let mut near = Side::new(source, start, Way::Forwards, work)?;
    let mut far = Side::new(source, target, Way::Backwards, work)?;
    let most = work.opts.max_depth as usize;
    for length in 1..=most {
        let (side, other) = match near.ahead <= far.ahead {
            true => (&mut near, &far),
            false => (&mut far, &near),
        };
        side.expand(source, work)?;
        let last = side.levels.last().into_iter().flatten();
        let meeting: Vec<&str> = last
            .filter(|vertex| other.met.contains_key(*vertex))
            .copied()
            .collect();
        if !meeting.is_empty() {
            return Ok(Some(best_of_the_shortest(near, far, &meeting)));
        }
        if length < most {
            side.look_ahead(source, work)?;
        }
        if side.ahead == 0 {
            return Ok(None);
        }
    }
    Ok(None)
}

/// What has been met from one end: the vertices level by level, and between
/// two levels every link from the one to the other.
struct Side<'a> {
    way: Way,
    levels: Vec<Vec<&'a str>>,
    /// `links[n]` are those between the levels `n` and `n + 1`.
    links: Vec<Vec<Link<'a>>>,
    /// The level of each vertex, and its place there.
    met: HashMap<&'a str, (usize, usize)>,
    /// How many links the last level has to look at.
    ahead: usize,
}

struct Link<'a> {
    /// The place of its vertex in the level nearer to the end of this side,
    /// and in the one after it.
    near: usize,
    far: usize,
    step: Step<'a>,
}

/// A vertex on a shortest path, by the best way to it.
struct Kept<'a> {
    vertex: &'a str,
    /// Its place among those kept one level before, and the edge from there.
    parent: usize,
    edge: Option<Step<'a>>,
    /// The product of the confidences up to here.
    confidence: f64,
}

/// No place among those kept.
const NOT_KEPT: usize = usize::MAX;

impl<'a> Side<'a> {
    fn new(
        source: &'a impl TraversalSource,
        end: &'a str,
        way: Way,
        work: &mut Work,
    ) -> Result<Self> {
        Ok(Self {
            way,
            levels: vec![vec![end]],
            links: Vec::new(),
            met: HashMap::from([(end, (0, 0))]),
            ahead: work.links(source, end, way)?,
        })
    }

    /// Add the next level: every vertex not met before that a link of the last
    /// one leads to, and all links to it.
    fn expand(&mut self, source: &'a impl TraversalSource, work: &mut Work) -> Result<()> {
        work.add(self.ahead)?;
        let level = self.levels.len();
        let (mut next, mut found) = (Vec::new(), Vec::new());
        for (near, vertex) in self.levels[level - 1].iter().enumerate() {
            for step in steps(source, vertex, work.opts, self.way) {
                let vertex: &str = step.vertex;
                let (at, far) = *self.met.entry(vertex).or_insert_with(|| {
                    next.push(vertex);
                    (level, next.len() - 1)
                });
                if at == level {
                    found.push(Link { near, far, step });
                }
            }
        }
        self.levels.push(next);
        self.links.push(found);
        self.ahead = 0;
        Ok(())
    }

    /// Look up how many links the last level has. Not before the two sides are
    /// known not to have met there: behind a hub that is most of the work.
    fn look_ahead(&mut self, source: &impl TraversalSource, work: &mut Work) -> Result<()> {
        for vertex in self.levels.last().into_iter().flatten() {
            self.ahead += work.links(source, vertex, self.way)?;
        }
        Ok(())
    }

    /// Of the links those that lead from this end to a vertex of `meeting`,
    /// all of which are in the last level.
    fn keep_only_to(&mut self, meeting: &[&str]) {
        let Some(last) = self.levels.last() else {
            return;
        };
        let mut wanted = vec![false; last.len()];
        for vertex in meeting {
            wanted[self.met[vertex].1] = true;
        }
        for (links, level) in self.links.iter_mut().zip(&self.levels).rev() {
            links.retain(|link| wanted[link.far]);
            wanted = vec![false; level.len()];
            for link in links {
                wanted[link.near] = true;
            }
        }
    }
}

/// Of the shortest paths, all of which lead through one vertex of `meeting`,
/// the one that the walk from the start keeps for the target.
fn best_of_the_shortest<'a>(
    mut near: Side<'a>,
    mut far: Side<'a>,
    meeting: &[&'a str],
) -> Route<'a> {
    near.keep_only_to(meeting);
    far.keep_only_to(meeting);
    let mut kept = vec![vec![Kept {
        vertex: near.levels[0][0],
        parent: 0,
        edge: None,
        confidence: 1.0,
    }]];
    // Of each place in a level, the one it has among those kept.
    let mut places = vec![0];
    for (links, level) in near.links.iter().zip(&near.levels[1..]) {
        let links = links.iter().map(|link| (link.near, link.far, &link.step));
        places = follow(&mut kept, links, &places, level);
    }
    // The far side has its own places for the vertices where the two meet, and
    // its links are followed towards their nearer end.
    let mut there = vec![NOT_KEPT; far.levels[far.links.len()].len()];
    for vertex in meeting {
        there[far.met[vertex].1] = places[near.met[vertex].1];
    }
    places = there;
    for (links, level) in far.links.iter().zip(&far.levels).rev() {
        let links = links.iter().map(|link| (link.far, link.near, &link.step));
        places = follow(&mut kept, links, &places, level);
    }

    let mut route = Vec::with_capacity(kept.len() - 1);
    let mut at = 0;
    for level in kept.iter().rev() {
        let Kept { vertex, edge, .. } = level[at];
        route.extend(edge.map(|edge| (edge, vertex)));
        at = level[at].parent;
    }
    route.reverse();
    route
}

/// Follow `links`, each with the place of its two vertices, from the vertices
/// kept last to those of the next `level`, in the order of the walk. A vertex
/// keeps its place when a better edge to it comes later. Returns the places in
/// `level` of those kept.
fn follow<'a, 'l>(
    kept: &mut Vec<Vec<Kept<'a>>>,
    links: impl Iterator<Item = (usize, usize, &'l Step<'a>)>,
    places: &[usize],
    level: &[&'a str],
) -> Vec<usize>
where
    'a: 'l,
{
    let mut links: Vec<_> = links
        .map(|(from, to, step)| (places[from], to, step))
        .collect();
    links.sort_unstable_by_key(|(parent, _, step)| (*parent, step.order()));
    let from = &kept[kept.len() - 1];
    let mut next: Vec<Kept> = Vec::new();
    let mut found = vec![NOT_KEPT; level.len()];
    for (parent, to, step) in links {
        let way = Kept {
            vertex: level[to],
            parent,
            edge: Some(*step),
            confidence: from[parent].confidence * step.edge.confidence,
        };
        if found[to] == NOT_KEPT {
            found[to] = next.len();
            next.push(way);
        } else if way.confidence > next[found[to]].confidence {
            next[found[to]] = way;
        }
    }
    kept.push(next);
    found
}
