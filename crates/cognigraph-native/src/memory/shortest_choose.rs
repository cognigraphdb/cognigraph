//! The best paths among the links that a search has read.
//!
//! The first path is searched for. Any other one leaves the paths found before
//! it at some vertex: so for each vertex of a path that was found, the best
//! path is searched for that goes there on the same way and then takes a link
//! that no path found so far takes from there. The next path is the best of
//! all those. No path is found twice this way, and nothing is searched for
//! again where a path only follows the one it left before.

use std::cmp::Ordering;
use std::collections::VecDeque;

use cognigraph_core::{PathOrder, PathWorth, Result};

use super::shortest_ends::Front;
use super::shortest_gather::Wanted;
use super::shortest_left::{Left, NEVER};
use super::shortest_links::Links;

/// Whether `score` is at least `known`, or less by so little that the two may
/// count as equal.
fn may_match(score: f64, known: f64) -> bool {
    score * (1.0 + 2e-13) >= known
}

/// Which paths there are to choose from.
pub(super) struct Among<'f> {
    /// Those over this many edges at most.
    pub most: usize,
    /// Those with a score above the best that any other path can have.
    pub unread: Option<Unread<'f>>,
    /// The first path, when it was found before.
    pub first: Option<Vec<u32>>,
}

/// The paths with a link that was not read.
#[derive(Clone, Copy)]
pub(super) struct Unread<'f> {
    /// The best score that one of them can have.
    pub score: f64,
    /// The ways that were followed from the start, and the score of the best
    /// one that was not.
    pub near: &'f Front,
    pub next: f64,
}

impl Unread<'_> {
    /// Whether each of these paths comes before every one that was not read,
    /// and before every one that may count as equal to it.
    pub fn come_after(&self, links: &Links, order: PathOrder, paths: &[Vec<u32>]) -> bool {
        let mut scores = paths.iter().map(|path| worth(links, order, path).score());
        scores.all(|score| !may_match(self.score, score))
    }

    /// Whether a path that goes on from `vertex` with the score `rest` can
    /// be better than these. A little more than rounding can take away is
    /// added.
    pub fn is_worse_than(&self, vertex: u32, rest: f64) -> bool {
        let so_far = self.near.score(vertex).unwrap_or(0.0).max(self.next);
        so_far * rest * (1.0 + 1e-9) > self.score
    }
}

impl Among<'_> {
    pub fn everything(wanted: &Wanted) -> Self {
        Self {
            most: wanted.most,
            unread: None,
            first: None,
        }
    }
}

/// The best paths among those that `links` hold, the best first.
pub(super) fn choose(links: &Links, wanted: &Wanted, among: &Among) -> Result<Vec<Vec<u32>>> {
    let Some(mut choice) = Choice::new(links, wanted, among) else {
        return Ok(Vec::new());
    };
    let first = match &among.first {
        Some(first) => Some(choice.path(first.clone())),
        None if wanted.walked => Some(choice.path(choice.walk())),
        None => choice.best_after(&[], &[], None)?,
    };
    let Some(first) = first else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    // The best paths known after those found, in order.
    let mut others: VecDeque<Branch> = VecDeque::new();
    let mut now = Branch {
        path: first,
        at: 0,
        taken: Vec::new(),
    };
    loop {
        let more = wanted.k - found.len() - 1;
        for at in now.at..now.path.links.len() {
            if more == 0 {
                break;
            }
            let mut taken = std::mem::take(&mut now.taken);
            taken.push(now.path.links[at]);
            // One that comes after enough others is of no use.
            let last = others.get(more - 1).map(|branch| &branch.path);
            if let Some(path) = choice.best_after(&now.path.links[..at], &taken, last)? {
                let after = |other: &Branch| choice.compare(&path, &other.path).is_ge();
                let place = others.iter().take_while(|other| after(other)).count();
                others.insert(place, Branch { path, at, taken });
                others.truncate(more);
            }
        }
        found.push(now.path.links);
        match others.pop_front() {
            Some(next) if more > 0 => now = next,
            _ => return Ok(found),
        }
    }
}

/// Whether a path has the score 0.
pub(super) fn is_zero(links: &Links, order: PathOrder, path: &[u32]) -> bool {
    worth(links, order, path).score() == 0.0
}

fn worth(links: &Links, order: PathOrder, path: &[u32]) -> PathWorth {
    let factors = path
        .iter()
        .map(|link| order.factor(links.link(*link).step.edge.confidence));
    factors.fold(PathWorth::START, PathWorth::then)
}

struct Path {
    links: Vec<u32>,
    worth: PathWorth,
}

/// A path that leaves those found before it at its link `at`, where they take
/// the links `taken`.
struct Branch {
    path: Path,
    at: usize,
    taken: Vec<u32>,
}

/// A way from the start, or from the end of the part that is given, to a
/// vertex.
#[derive(Clone, Copy)]
struct Reached {
    vertex: u32,
    /// The way it continues, and by which link.
    parent: u32,
    link: u32,
    len: u32,
    worth: PathWorth,
}

struct Choice<'c, 'a> {
    links: &'c Links<'a>,
    wanted: &'c Wanted,
    among: &'c Among<'c>,
    /// The links from each vertex that a path can take, in the order of a
    /// traversal.
    useful: Vec<Vec<u32>>,
    left: Left,
    ways: Vec<Reached>,
    /// The way to each vertex, for the search `turn`.
    known: Vec<(u32, u32)>,
    turn: u32,
}

/// The vertex is on the part of the path that is given.
const SHUT: u32 = u32::MAX;

impl<'c, 'a> Choice<'c, 'a> {
    /// `None` when no path leads from the start to the target.
    fn new(links: &'c Links<'a>, wanted: &'c Wanted, among: &'c Among<'c>) -> Option<Self> {
        let (left, useful) = Left::of(links, wanted, among)?;
        Some(Self {
            links,
            wanted,
            among,
            useful,
            left,
            ways: Vec::new(),
            known: vec![(0, 0); links.vertices()],
            turn: 0,
        })
    }

    fn path(&self, links: Vec<u32>) -> Path {
        let worth = worth(self.links, self.wanted.order, &links);
        Path { links, worth }
    }

    fn compare(&self, one: &Path, other: &Path) -> Ordering {
        let place = |path: &Path| (path.worth, path.links.len());
        let order = self.wanted.order.compare(place(one), place(other));
        order.then_with(|| {
            let mut links = one.links.iter().zip(&other.links);
            let apart = links.find(|(one, other)| one != other);
            apart.map_or(Ordering::Equal, |(one, other)| {
                let step = |link: u32| self.links.link(link).step.order();
                step(*one).cmp(&step(*other))
            })
        })
    }

    /// Whether a way of this worth over `len` edges to `vertex` can still
    /// become a path that is wanted, and comes before `last`.
    fn can_become(&self, worth: PathWorth, len: usize, vertex: u32, last: Option<&Path>) -> bool {
        match &self.left {
            Left::Edges(left) => {
                let most = last.map_or(NEVER, |last| last.links.len());
                len.saturating_add(left[vertex as usize]) <= most.min(self.among.most)
            }
            Left::Score(left) => {
                let most = worth.score() * left[vertex as usize];
                let read = self.among.unread.is_none_or(|unread| most > unread.score);
                read && last.is_none_or(|last| may_match(most, last.worth.score()))
            }
        }
    }

    /// The best path that starts with the links `given`, goes on with none of
    /// `taken`, and comes before `last` or with it.
    fn best_after(
        &mut self,
        given: &[u32],
        taken: &[u32],
        last: Option<&Path>,
    ) -> Result<Option<Path>> {
        let (links, order) = (self.links, self.wanted.order);
        self.turn += 1;
        let turn = self.turn;
        let mut from = self.wanted.start;
        for link in given {
            self.known[from as usize] = (turn, SHUT);
            from = links.link(*link).to;
        }
        self.known[from as usize] = (turn, SHUT);
        self.ways.clear();
        self.ways.push(Reached {
            vertex: from,
            parent: 0,
            link: 0,
            len: given.len() as u32,
            worth: worth(links, order, given),
        });
        let place = |way: &Reached| (way.worth, way.len as usize);
        let better =
            |new: &Reached, known: &Reached| order.compare(place(new), place(known)).is_lt();
        let mut found: Option<Reached> = None;
        let mut level = vec![0u32];
        for len in given.len() + 1..=self.among.most {
            let mut next = Vec::new();
            for at in level {
                let way = self.ways[at as usize];
                if found
                    .is_some_and(|found| (found.len as usize) < len && !self.beats(&way, &found))
                {
                    continue;
                }
                links.again(self.useful[way.vertex as usize].len())?;
                for link in &self.useful[way.vertex as usize] {
                    if at == 0 && taken.contains(link) {
                        continue;
                    }
                    let to = links.link(*link).to;
                    let known = self.known[to as usize];
                    if known == (turn, SHUT) {
                        continue;
                    }
                    let factor = order.factor(links.link(*link).step.edge.confidence);
                    let new = Reached {
                        vertex: to,
                        parent: at,
                        link: *link,
                        len: len as u32,
                        worth: way.worth.then(factor),
                    };
                    if !self.can_become(new.worth, len, to, last) {
                        continue;
                    }
                    if to == self.wanted.target {
                        if found.is_none_or(|found| better(&new, &found)) {
                            found = Some(new);
                        }
                    } else if known.0 != turn || better(&new, &self.ways[known.1 as usize]) {
                        let at = self.ways.len() as u32;
                        self.known[to as usize] = (turn, at);
                        self.ways.push(new);
                        next.push(at);
                    }
                }
            }
            if next.is_empty() || found.is_some() && order.by_length() {
                break;
            }
            // Of the ways to a vertex over as many edges only the best is
            // followed. It is known now, and not while the next level is
            // looked for: a better way over one more edge replaces this one,
            // but may be too long to go on from.
            next.retain(|at| self.known[self.ways[*at as usize].vertex as usize].1 == *at);
            level = next;
        }
        Ok(found.map(|found| {
            let mut path = given.to_vec();
            let mut way = found;
            while way.len as usize > given.len() {
                path.push(way.link);
                way = self.ways[way.parent as usize];
            }
            path[given.len()..].reverse();
            Path {
                links: path,
                worth: found.worth,
            }
        }))
    }

    /// Whether `way` can become a better path than `found`, which has fewer
    /// edges than it would have. They take something off its score, so it does
    /// not go on for long where all scores are equal.
    fn beats(&self, way: &Reached, found: &Reached) -> bool {
        match &self.left {
            Left::Edges(_) => false,
            Left::Score(left) => {
                let most = way.worth.score() * left[way.vertex as usize];
                may_match(most, found.worth.score())
            }
        }
    }

    /// Of the shortest paths, which are the only ones here, the one that a
    /// traversal keeps for the target when it returns each vertex once: a
    /// vertex keeps its place among the others when a better edge to it comes
    /// later.
    fn walk(&self) -> Vec<u32> {
        struct Kept {
            vertex: u32,
            parent: usize,
            link: u32,
            confidence: f64,
        }
        let mut levels = vec![vec![Kept {
            vertex: self.wanted.start,
            parent: 0,
            link: 0,
            confidence: 1.0,
        }]];
        // The place of each vertex in its level.
        let mut places = vec![NEVER; self.useful.len()];
        // A path of no more than so many edges is there, or this would not
        // have been called.
        for _ in 0..self.among.most {
            if places[self.wanted.target as usize] != NEVER {
                break;
            }
            let level = &levels[levels.len() - 1];
            let mut next: Vec<Kept> = Vec::new();
            for (parent, kept) in level.iter().enumerate() {
                for link in &self.useful[kept.vertex as usize] {
                    let edge = self.links.link(*link);
                    let way = Kept {
                        vertex: edge.to,
                        parent,
                        link: *link,
                        confidence: kept.confidence * edge.step.edge.confidence,
                    };
                    let place = &mut places[edge.to as usize];
                    if *place == NEVER {
                        *place = next.len();
                        next.push(way);
                    } else if way.confidence > next[*place].confidence {
                        next[*place] = way;
                    }
                }
            }
            levels.push(next);
        }
        let mut path = Vec::with_capacity(levels.len() - 1);
        let mut at = places[self.wanted.target as usize];
        for level in levels[1..].iter().rev() {
            path.push(level[at].link);
            at = level[at].parent;
        }
        path.reverse();
        path
    }
}
