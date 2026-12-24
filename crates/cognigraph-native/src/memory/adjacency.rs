//! The edges of one collection by the vertex at each end, so that a walk
//! costs the degree of its vertices and not the size of the collection.
//!
//! An index is built once from the rows and then takes the writes to them
//! ([`AdjacencyIndex::apply`]). A copy is cheap and stays as it is: the index
//! is in parts that copies share, and a change copies the parts it touches.
//! A walk that reads without the state lock keeps such a copy.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

/// Parts of an index. A write that follows a copy costs one part of the
/// vertices for each end of its edge, and one part of the edges.
const PARTS: usize = 256;

#[derive(Clone, Default)]
pub(super) struct AdjacencyIndex {
    /// By vertex id; a vertex without edges is not there.
    vertices: Parts<Arc<Adjacent>>,
    /// By edge key: what the lists of its ends have of it.
    edges: Parts<Edge>,
    len: usize,
}

/// The edges of one vertex, in key order.
#[derive(Clone, Default)]
struct Adjacent {
    outbound: Vec<Neighbor>,
    inbound: Vec<Neighbor>,
}

/// One edge as a vertex at one of its ends has it.
#[derive(Clone)]
pub(super) struct Neighbor {
    pub(super) key: Arc<str>,
    /// The vertex at the other end, when the edge names one.
    pub(super) vertex: Option<Arc<str>>,
    pub(super) confidence: f64,
}

#[derive(Clone, PartialEq)]
struct Edge {
    from: Option<Arc<str>>,
    to: Option<Arc<str>>,
    confidence: f64,
}

/// A published write of one edge.
pub(super) struct EdgeChange {
    key: Box<str>,
    /// `None` for a deleted edge.
    edge: Option<Edge>,
}

impl Edge {
    /// The edge of a row, whose vertices `name` names.
    fn of(edge: &Value, name: impl Fn(&str) -> Arc<str>) -> Self {
        let end = |field: &str| edge.get(field).and_then(Value::as_str).map(&name);
        Self {
            from: end("_from"),
            to: end("_to"),
            confidence: super::helpers::confidence(edge),
        }
    }

    /// The vertices that list the edge, and whether it leaves them.
    fn ends(&self) -> impl Iterator<Item = (&Arc<str>, bool)> {
        let from = self.from.iter().map(|vertex| (vertex, true));
        from.chain(self.to.iter().map(|vertex| (vertex, false)))
    }

    /// What the vertex at one end has of it.
    fn neighbor(&self, key: &Arc<str>, outbound: bool) -> Neighbor {
        let other = if outbound { &self.to } else { &self.from };
        Neighbor {
            key: key.clone(),
            vertex: other.clone(),
            confidence: self.confidence,
        }
    }
}

impl EdgeChange {
    pub(super) fn put(key: &str, edge: &Value) -> Self {
        Self {
            key: key.into(),
            edge: Some(Edge::of(edge, |vertex| vertex.into())),
        }
    }

    pub(super) fn delete(key: &str) -> Self {
        Self {
            key: key.into(),
            edge: None,
        }
    }
}

impl AdjacencyIndex {
    /// An empty index with room for the edges of a collection.
    pub(super) fn with_room_for(edges: usize) -> Self {
        let room = edges / PARTS;
        let part = || Arc::new(HashMap::with_capacity(room + room / 8));
        Self {
            edges: Parts((0..PARTS).map(|_| part()).collect()),
            ..Self::default()
        }
    }

    /// How many edges it holds.
    pub(super) fn len(&self) -> usize {
        self.len
    }

    /// Add an edge whose key comes after those of all edges it holds.
    pub(super) fn add(&mut self, key: &str, edge: &Value) {
        let key: Arc<str> = key.into();
        let edge = Edge::of(edge, |vertex| self.name(vertex));
        for (vertex, outbound) in edge.ends() {
            let part = self.vertices.part_mut(vertex);
            let adjacent = match part.get_mut(vertex) {
                Some(adjacent) => adjacent,
                None => part.entry(vertex.clone()).or_default(),
            };
            let list = Arc::make_mut(adjacent).list_mut(outbound);
            list.push(edge.neighbor(&key, outbound));
        }
        self.edges.part_mut(&key).insert(key, edge);
        self.len += 1;
    }

    /// The name of a vertex as the index already has it, so that each is in
    /// memory once.
    fn name(&self, vertex: &str) -> Arc<str> {
        let known = self.vertices.name(vertex).cloned();
        known.unwrap_or_else(|| vertex.into())
    }

    /// Follow `changes`, the oldest first. The cost is that of the lists they
    /// touch, each of which is written once.
    pub(super) fn apply(&mut self, changes: Vec<EdgeChange>) {
        let last: HashMap<Box<str>, Option<Edge>> = changes
            .into_iter()
            .map(|change| (change.key, change.edge))
            .collect();
        type Changed = Vec<(Arc<str>, Option<Neighbor>)>;
        let mut lists: HashMap<(Arc<str>, bool), Changed> = HashMap::new();
        for (key, edge) in last {
            let old = self.edges.get(&key);
            if old == edge.as_ref() {
                continue;
            }
            let key = self.edges.name(&key).cloned().unwrap_or(key.into());
            for (vertex, outbound) in old.iter().flat_map(|old| old.ends()) {
                let list = lists.entry((vertex.clone(), outbound)).or_default();
                list.push((key.clone(), None));
            }
            self.len -= usize::from(old.is_some());
            let edge = edge.map(|edge| Edge {
                from: edge.from.map(|vertex| self.name(&vertex)),
                to: edge.to.map(|vertex| self.name(&vertex)),
                ..edge
            });
            let part = self.edges.part_mut(&key);
            let Some(edge) = edge else {
                part.remove(&key);
                continue;
            };
            for (vertex, outbound) in edge.ends() {
                let list = lists.entry((vertex.clone(), outbound)).or_default();
                list.push((key.clone(), Some(edge.neighbor(&key, outbound))));
            }
            part.insert(key, edge);
            self.len += 1;
        }
        for ((vertex, outbound), changed) in lists {
            let part = self.vertices.part_mut(&vertex);
            let adjacent = Arc::make_mut(part.entry(vertex.clone()).or_default());
            merge(adjacent.list_mut(outbound), changed);
            if adjacent.outbound.is_empty() && adjacent.inbound.is_empty() {
                part.remove(&vertex);
            }
        }
    }

    fn list(&self, vertex: &str, outbound: bool) -> &[Neighbor] {
        match self.vertices.get(vertex) {
            Some(adjacent) if outbound => &adjacent.outbound,
            Some(adjacent) => &adjacent.inbound,
            None => &[],
        }
    }

    /// How many edges leave or enter `vertex`.
    pub(super) fn degree(&self, vertex: &str, outbound: bool) -> usize {
        self.list(vertex, outbound).len()
    }

    /// The edges that leave or enter `vertex`, in key order.
    pub(super) fn adjacent(&self, vertex: &str, outbound: bool) -> impl Iterator<Item = &Neighbor> {
        let edges = self.list(vertex, outbound).iter();
        #[cfg(test)]
        let edges = edges.inspect(|_| VISITED.set(VISITED.get() + 1));
        edges
    }
}

impl Adjacent {
    fn list_mut(&mut self, outbound: bool) -> &mut Vec<Neighbor> {
        if outbound {
            &mut self.outbound
        } else {
            &mut self.inbound
        }
    }
}

/// Put, replace and remove edges in a list, which stays in key order. A key
/// that is removed and put comes in that order.
fn merge(list: &mut Vec<Neighbor>, mut changed: Vec<(Arc<str>, Option<Neighbor>)>) {
    changed.sort_by(|a, b| a.0.cmp(&b.0));
    let room = list.len() + changed.len();
    let mut old = std::mem::replace(list, Vec::with_capacity(room)).into_iter();
    for (key, edge) in changed {
        let before = old.as_slice().partition_point(|edge| edge.key < key);
        list.extend(old.by_ref().take(before));
        if old.as_slice().first().is_some_and(|edge| edge.key == key) {
            old.next();
        }
        list.extend(edge);
    }
    list.extend(old);
}

/// A map in parts that its copies share until one of them changes.
#[derive(Clone)]
struct Parts<T>(Vec<Arc<HashMap<Arc<str>, T>>>);

impl<T> Default for Parts<T> {
    fn default() -> Self {
        Self(vec![Arc::default(); PARTS])
    }
}

impl<T> Parts<T> {
    fn part(&self, name: &str) -> &HashMap<Arc<str>, T> {
        &self.0[part_of(name)]
    }

    fn get(&self, name: &str) -> Option<&T> {
        self.part(name).get(name)
    }

    /// The name as the map has it.
    fn name(&self, name: &str) -> Option<&Arc<str>> {
        Some(self.part(name).get_key_value(name)?.0)
    }

    #[cfg(test)]
    fn iter(&self) -> impl Iterator<Item = (&Arc<str>, &T)> {
        self.0.iter().flat_map(|part| part.iter())
    }

    #[cfg(test)]
    fn unshared_with(&self, other: &Self) -> usize {
        let pairs = self.0.iter().zip(&other.0);
        pairs.filter(|(a, b)| !Arc::ptr_eq(a, b)).count()
    }
}

impl<T: Clone> Parts<T> {
    fn part_mut(&mut self, name: &str) -> &mut HashMap<Arc<str>, T> {
        Arc::make_mut(&mut self.0[part_of(name)])
    }
}

/// Spreads names over the parts. The maps have a hash of their own that
/// resists chosen names; names chosen to share a part only make it larger.
fn part_of(name: &str) -> usize {
    let hash = name.as_bytes().chunks(8).fold(0u64, |hash, chunk| {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        (hash.rotate_left(5) ^ u64::from_le_bytes(word)).wrapping_mul(0x517c_c1b7_2722_0a95)
    });
    (hash >> 56) as usize % PARTS
}

#[cfg(test)]
thread_local! {
    /// Edges walks of this thread have looked at.
    pub(super) static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[path = "adjacency_tests.rs"]
pub(super) mod tests;
