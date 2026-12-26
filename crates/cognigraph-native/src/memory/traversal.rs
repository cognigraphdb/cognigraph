//! The breadth-first traversal shared by resident and paged storage.
//!
//! The search keeps one node per expanded path: its vertex, the edge that
//! reached it and a pointer to its parent. Vertex and edge documents are
//! materialised once per traversal and shared (`Arc`) by every path that
//! passes through them, so a document on many paths costs one copy, not one
//! per path and position. The path budget counts expansions as before; the
//! byte budget counts the JSON text of each returned path's documents.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use cognigraph_core::{
    CogniGraphError, Direction, MAX_TRAVERSAL_BYTES, MAX_TRAVERSAL_PATHS, Result, TraversalOpts,
    TraversalPath, UniqueVertices,
};
use serde_json::Value;

use super::adjacency::{AdjacencyIndex, Neighbor};
use super::helpers::confidence;

/// An edge: the place of its collection in the list of the traversal, and its
/// key there. Two collections may use the same key.
pub(super) type EdgeId<'a> = (usize, &'a str);

/// A shared document and the length of its JSON text.
type Shared = (Arc<Value>, usize);

struct Node<'a> {
    vertex_id: Arc<str>,
    vertex: Arc<Value>,
    edge: Option<EdgeId<'a>>,
    parent: Option<usize>,
    depth: usize,
    /// The product of the path's edge confidences.
    confidence: f64,
    /// JSON bytes of vertices on the path. Count edges when returning it.
    bytes: usize,
}

/// Where the walk reads its documents from: indexes, edges and vertices of one
/// moment.
pub(super) trait TraversalSource {
    /// The vertex document for `vertex_id`; a placeholder when it is
    /// absent, an error when it exists and cannot be read.
    fn vertex(&self, vertex_id: &str) -> Result<Arc<Value>>;
    /// The index of each listed edge collection, in that order.
    fn indexes(&self) -> &[Arc<AdjacencyIndex>];
    /// The edge document of `edge`.
    fn edge(&self, edge: EdgeId) -> Result<Option<Arc<Value>>>;
}

/// Which end of its edges a step starts from.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Way {
    /// From a vertex to the next one of a path.
    Forwards,
    /// From a vertex to the one before it.
    Backwards,
}

/// One edge a path can take, as its index has it.
#[derive(Clone, Copy)]
pub(super) struct Step<'a> {
    /// The place of its collection in the list of the traversal.
    place: usize,
    /// Whether a path takes it from `_from` to `_to`.
    outbound: bool,
    pub(super) edge: &'a Neighbor,
    /// The vertex it leads to.
    pub(super) vertex: &'a Arc<str>,
}

impl<'a> Step<'a> {
    pub(super) fn id(&self) -> EdgeId<'a> {
        (self.place, &self.edge.key)
    }

    /// The order of the steps from one vertex.
    pub(super) fn order(&self) -> (usize, bool, &'a str) {
        (self.place, !self.outbound, &self.edge.key)
    }
}

/// The lists of edges at a vertex that a path can take, each with the place of
/// its collection, whether the path takes them outbound, and whether they
/// leave this vertex.
pub(super) fn lists(opts: &TraversalOpts, way: Way) -> impl Iterator<Item = (usize, bool, bool)> {
    let listed = opts.edges.iter().enumerate();
    listed.flat_map(move |(place, edges)| {
        let taken = [true, false]
            .into_iter()
            .filter(|outbound| match edges.direction {
                Direction::Outbound => *outbound,
                Direction::Inbound => !outbound,
                Direction::Any => true,
            });
        taken.map(move |outbound| (place, outbound, outbound == (way == Way::Forwards)))
    })
}

/// The steps from `vertex` over edges strong enough: the edge collections in
/// the order listed, of each the outbound edges before the inbound ones, in key
/// order.
pub(super) fn steps<'a>(
    source: &'a impl TraversalSource,
    vertex: &str,
    opts: &TraversalOpts,
    way: Way,
) -> impl Iterator<Item = Step<'a>> {
    lists(opts, way).flat_map(move |(place, outbound, leaving)| {
        let edges = source.indexes()[place].adjacent(vertex, leaving);
        edges.filter_map(move |edge| {
            let strong = opts.min_confidence.is_none_or(|min| edge.confidence >= min);
            let vertex = edge.vertex.as_ref().filter(|_| strong)?;
            Some(Step {
                place,
                outbound,
                edge,
                vertex,
            })
        })
    })
}

/// How many edges [`steps`] looks at.
pub(super) fn links(
    source: &impl TraversalSource,
    vertex: &str,
    opts: &TraversalOpts,
    way: Way,
) -> usize {
    let lists = lists(opts, way);
    lists
        .map(|(place, _, leaving)| source.indexes()[place].degree(vertex, leaving))
        .sum()
}

/// The document of an edge that an index names.
pub(super) fn edge_document(
    source: &impl TraversalSource,
    id: EdgeId,
    opts: &TraversalOpts,
) -> Result<Arc<Value>> {
    source.edge(id)?.ok_or_else(|| {
        let place = &opts.edges[id.0].collection;
        CogniGraphError::BackendError(format!("indexed edge {place}/{} has no row", id.1))
    })
}

/// The paths a traversal returns: with a target the shortest one to it.
pub(super) fn paths(
    source: &impl TraversalSource,
    start_vertex: &str,
    opts: &TraversalOpts,
) -> Result<Vec<TraversalPath>> {
    match &opts.target {
        Some(target) => {
            let path = super::shortest::path(source, start_vertex, target, opts)?;
            Ok(path.into_iter().collect())
        }
        None => walk(source, start_vertex, opts),
    }
}

/// The paths from `start_vertex` within `opts`, breadth first: every simple
/// one, or the one kept for each vertex (see [`UniqueVertices`]).
fn walk<'a>(
    source: &'a impl TraversalSource,
    start_vertex: &str,
    opts: &TraversalOpts,
) -> Result<Vec<TraversalPath>> {
    let mut vertices: HashMap<String, Shared> = HashMap::new();
    let mut edges: HashMap<EdgeId<'a>, Shared> = HashMap::new();
    let mut load = |id: EdgeId<'a>| -> Result<Shared> {
        if let Some(edge) = edges.get(&id) {
            return Ok(edge.clone());
        }
        let edge = shared(edge_document(source, id, opts)?);
        edges.insert(id, edge.clone());
        Ok(edge)
    };
    let mut vertex = |id: &str| -> Result<Shared> {
        if let Some(found) = vertices.get(id) {
            return Ok(found.clone());
        }
        let found = shared(source.vertex(id)?);
        vertices.insert(id.to_string(), found.clone());
        Ok(found)
    };

    let (start, start_bytes) = vertex(start_vertex)?;
    let mut nodes = vec![Node {
        vertex_id: start_vertex.into(),
        vertex: start,
        edge: None,
        parent: None,
        depth: 0,
        confidence: 1.0,
        bytes: start_bytes,
    }];
    // The node of each vertex met, when a vertex may have only one.
    let mut reached = (opts.unique_vertices == UniqueVertices::Global)
        .then(|| HashMap::from([(Arc::<str>::from(start_vertex), 0usize)]));
    let mut queue = VecDeque::from([0usize]);
    let mut paths = Vec::new();
    let (mut expanded, mut returned_bytes) = (0usize, 0usize);

    while let Some(index) = queue.pop_front() {
        let depth = nodes[index].depth;
        if depth >= opts.min_depth as usize && depth <= opts.max_depth as usize {
            let (path, bytes) = path_to(&nodes, index, opts, &mut load)?;
            returned_bytes = returned_bytes.saturating_add(bytes);
            if returned_bytes > MAX_TRAVERSAL_BYTES {
                return Err(cognigraph_core::traversal_bytes_exceeded(
                    start_vertex,
                    opts,
                ));
            }
            paths.push(path);
        }
        if depth >= opts.max_depth as usize {
            continue;
        }
        let current = nodes[index].vertex_id.clone();
        for step in steps(source, &current, opts, Way::Forwards) {
            let next = step.vertex;
            let confidence = nodes[index].confidence * step.edge.confidence;
            match &reached {
                None if on_path(&nodes, index, next) => continue,
                None => {}
                Some(reached) => {
                    if let Some(&known) = reached.get(&**next) {
                        // One level down nothing is expanded yet, so a better
                        // path there can still take the vertex over.
                        if nodes[known].depth == depth + 1 && confidence > nodes[known].confidence {
                            let bytes = nodes[index].bytes.saturating_add(vertex(next)?.1);
                            let node = &mut nodes[known];
                            (node.edge, node.parent) = (Some(step.id()), Some(index));
                            (node.confidence, node.bytes) = (confidence, bytes);
                        }
                        continue;
                    }
                }
            }
            expanded += 1;
            if expanded > MAX_TRAVERSAL_PATHS {
                return Err(cognigraph_core::traversal_budget_exceeded(
                    start_vertex,
                    opts,
                ));
            }
            let (next_doc, vertex_bytes) = vertex(next)?;
            let bytes = nodes[index].bytes.saturating_add(vertex_bytes);
            if let Some(reached) = &mut reached {
                reached.insert(next.clone(), nodes.len());
            }
            nodes.push(Node {
                vertex_id: next.clone(),
                vertex: next_doc,
                edge: Some(step.id()),
                parent: Some(index),
                depth: depth + 1,
                confidence,
                bytes,
            });
            queue.push_back(nodes.len() - 1);
        }
    }
    Ok(paths)
}

fn shared(document: Arc<Value>) -> Shared {
    let bytes = cognigraph_core::json_text_len(&document);
    (document, bytes)
}

/// Whether a vertex document on the path ending at `index` has `_id` equal to
/// `vertex_id`, the cycle check of the copying traversal.
fn on_path(nodes: &[Node], mut index: usize, vertex_id: &str) -> bool {
    loop {
        let node = &nodes[index];
        if node.vertex.get("_id").and_then(Value::as_str) == Some(vertex_id) {
            return true;
        }
        match node.parent {
            Some(parent) => index = parent,
            None => return false,
        }
    }
}

fn path_to<'a>(
    nodes: &[Node<'a>],
    index: usize,
    opts: &TraversalOpts,
    load: &mut impl FnMut(EdgeId<'a>) -> Result<Shared>,
) -> Result<(TraversalPath, usize)> {
    let mut bytes = nodes[index].bytes;
    let depth = nodes[index].depth;
    let mut vertices = Vec::with_capacity(depth + 1);
    let mut edges = Vec::with_capacity(depth);
    let mut at = Some(index);
    while let Some(position) = at {
        let node = &nodes[position];
        vertices.push(node.vertex.clone());
        if let Some(id) = node.edge {
            let (edge, len) = load(id)?;
            bytes = bytes.saturating_add(len);
            edges.push(edge);
        }
        at = node.parent;
    }
    vertices.reverse();
    edges.reverse();
    let score = edges.iter().map(|edge| confidence(edge)).product::<f64>()
        * opts.path_decay.powi(depth as i32);
    Ok((
        TraversalPath {
            vertices,
            edges,
            depth,
            score,
        },
        bytes,
    ))
}
