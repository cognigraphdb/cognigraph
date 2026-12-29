//! The links that a search for the paths to a target has read, and how much it
//! has done for them.
//!
//! Each list of links is read from the edge indexes once. From then on the
//! search knows its vertices by number and follows their links without looking
//! up a name.

use std::cell::Cell;
use std::collections::HashMap;

use cognigraph_core::{
    MAX_SHORTEST_PATH_LINKS, Result, TraversalOpts, shortest_path_budget_exceeded,
};

use super::traversal::{Step, TraversalSource, Way, links, lists, steps};

/// This many links followed again count as one that is read: about as many take
/// the same time.
const AGAIN: usize = 16;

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
    pub(super) static ALLOWED: Cell<Option<usize>> = const { Cell::new(None) };
}

/// What a search has done so far. A link that it reads counts, and so does
/// every list of links it looks up, or a search over many edge collections
/// would take many times as long within the same limit.
struct Work<'a> {
    start: &'a str,
    opts: &'a TraversalOpts,
    /// How many lists of links each vertex has.
    lists: usize,
    read: Cell<usize>,
    again: Cell<usize>,
}

impl Work<'_> {
    /// Count what is about to be done.
    fn add(&self, read: usize, again: usize) -> Result<()> {
        self.read.set(self.read.get().saturating_add(read));
        self.again.set(self.again.get().saturating_add(again));
        match self.read.get().saturating_add(self.again.get() / AGAIN) > allowed() {
            true => Err(shortest_path_budget_exceeded(self.start, self.opts)),
            false => Ok(()),
        }
    }
}

/// One edge from a vertex of a path to the next one.
pub(super) struct Link<'a> {
    pub from: u32,
    pub to: u32,
    pub step: Step<'a>,
    /// The next link in the list of `from`, and in that of `to`.
    after: [u32; 2],
}

/// The links of a vertex to the next one of a path, and those from the one
/// before. Without its name, which few searches need: every link that is read
/// looks up its vertex, and these stay in the cache.
struct Vertex {
    ahead: List,
    behind: List,
}

/// The links of a vertex one way. They are chained through [`Link::after`]:
/// most vertices have a link or two, and memory of its own for each list would
/// take longer than reading them.
struct List {
    /// The last one read, and how many there are, also from their other end.
    last: u32,
    kept: u32,
    /// Whether it was read here, so that all are there.
    open: bool,
    /// How many there are to look at, once this was looked up.
    len: Option<u32>,
}

/// The end of a list.
const NONE: u32 = u32::MAX;

impl List {
    const EMPTY: Self = Self {
        last: NONE,
        kept: 0,
        open: false,
        len: None,
    };

    /// Put `link` before the others, and give the one that comes after it.
    fn add(&mut self, link: u32) -> u32 {
        self.kept += 1;
        std::mem::replace(&mut self.last, link)
    }
}

impl Vertex {
    fn list(&self, way: Way) -> &List {
        match way {
            Way::Forwards => &self.ahead,
            Way::Backwards => &self.behind,
        }
    }

    fn list_mut(&mut self, way: Way) -> &mut List {
        match way {
            Way::Forwards => &mut self.ahead,
            Way::Backwards => &mut self.behind,
        }
    }
}

pub(super) struct Links<'a> {
    work: Work<'a>,
    numbers: HashMap<&'a str, u32>,
    names: Vec<&'a str>,
    vertices: Vec<Vertex>,
    links: Vec<Link<'a>>,
}

impl<'a> Links<'a> {
    pub fn new(start: &'a str, opts: &'a TraversalOpts) -> Self {
        Self {
            work: Work {
                start,
                opts,
                lists: lists(opts, Way::Forwards).count(),
                read: Cell::new(0),
                again: Cell::new(0),
            },
            numbers: HashMap::new(),
            names: Vec::new(),
            vertices: Vec::new(),
            links: Vec::new(),
        }
    }

    /// The number of a vertex, a new one for a new vertex.
    pub fn number(&mut self, name: &'a str) -> u32 {
        *self.numbers.entry(name).or_insert_with(|| {
            self.names.push(name);
            self.vertices.push(Vertex {
                ahead: List::EMPTY,
                behind: List::EMPTY,
            });
            self.vertices.len() as u32 - 1
        })
    }

    pub fn name(&self, vertex: u32) -> &'a str {
        self.names[vertex as usize]
    }

    pub fn vertices(&self) -> usize {
        self.vertices.len()
    }

    /// How many links are kept.
    pub fn len(&self) -> usize {
        self.links.len()
    }

    pub fn link(&self, link: u32) -> &Link<'a> {
        &self.links[link as usize]
    }

    /// The vertex that a link leads to one way.
    pub fn beyond(&self, link: u32, way: Way) -> u32 {
        let link = self.link(link);
        match way {
            Way::Forwards => link.to,
            Way::Backwards => link.from,
        }
    }

    /// The links from `vertex` one way that were read, in no order. All of
    /// them when it is open that way.
    pub fn at(&self, vertex: u32, way: Way) -> impl Iterator<Item = u32> {
        let mut next = self.vertices[vertex as usize].list(way).last;
        std::iter::from_fn(move || {
            let link = self.links.get(next as usize)?;
            let after = match way {
                Way::Forwards => link.after[0],
                Way::Backwards => link.after[1],
            };
            Some(std::mem::replace(&mut next, after))
        })
    }

    /// How many links [`Links::at`] gives.
    pub fn kept(&self, vertex: u32, way: Way) -> usize {
        self.vertices[vertex as usize].list(way).kept as usize
    }

    pub fn is_open(&self, vertex: u32, way: Way) -> bool {
        self.vertices[vertex as usize].list(way).open
    }

    /// Count links that are followed again.
    pub fn again(&self, links: usize) -> Result<()> {
        self.work.add(0, links)
    }

    /// Look up how many links there are to read at `vertex` one way.
    pub fn count(&mut self, source: &impl TraversalSource, vertex: u32, way: Way) -> Result<usize> {
        if let Some(len) = self.vertices[vertex as usize].list(way).len {
            return Ok(len as usize);
        }
        self.work.add(self.work.lists, 0)?;
        let len = links(source, self.name(vertex), self.work.opts, way);
        let kept = u32::try_from(len).unwrap_or(u32::MAX);
        self.vertices[vertex as usize].list_mut(way).len = Some(kept);
        Ok(len)
    }

    /// Read the links of `vertex` one way, unless they are there.
    pub fn open(&mut self, source: &'a impl TraversalSource, vertex: u32, way: Way) -> Result<()> {
        if self.is_open(vertex, way) {
            return Ok(());
        }
        let count = self.count(source, vertex, way)?;
        self.work.add(count, 0)?;
        let back = match way {
            Way::Forwards => Way::Backwards,
            Way::Backwards => Way::Forwards,
        };
        for step in steps(source, self.name(vertex), self.work.opts, way) {
            let other = self.number(step.vertex);
            // No path returns to a vertex, and what was read at the other end
            // is there.
            if other == vertex || self.is_open(other, back) {
                continue;
            }
            let (from, to) = match way {
                Way::Forwards => (vertex, other),
                Way::Backwards => (other, vertex),
            };
            let link = self.links.len() as u32;
            let after = [
                self.vertices[from as usize].ahead.add(link),
                self.vertices[to as usize].behind.add(link),
            ];
            self.links.push(Link {
                from,
                to,
                step,
                after,
            });
        }
        self.vertices[vertex as usize].list_mut(way).open = true;
        Ok(())
    }
}
