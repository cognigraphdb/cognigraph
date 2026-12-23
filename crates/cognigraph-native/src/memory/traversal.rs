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
    Direction, MAX_TRAVERSAL_BYTES, MAX_TRAVERSAL_PATHS, Result, TraversalOpts, TraversalPath,
    UniqueVertices,
};
use serde_json::Value;

use super::AdjacencyIndex;
use super::helpers::{confidence, edge_matches, next_vertex};

/// A shared document and the length of its JSON text.
type Shared = (Arc<Value>, usize);

struct Node<'a> {
    vertex_id: Arc<str>,
    vertex: Arc<Value>,
    edge: Option<&'a str>,
    parent: Option<usize>,
    depth: usize,
    /// The product of the path's edge confidences.
    confidence: f64,
    /// JSON bytes of vertices on the path. Count edges when returning it.
    bytes: usize,
}

/// Where the walk reads its documents from.
pub(super) trait TraversalSource {
    /// The vertex document for `vertex_id`; a placeholder when it is
    /// absent, an error when it exists and cannot be read.
    fn vertex(&self, vertex_id: &str) -> Result<Arc<Value>>;
    fn index(&self) -> &AdjacencyIndex;
    fn current(&self) -> bool;
    /// The edge document for `key`, if it still exists.
    fn edge(&self, key: &str) -> Result<Option<Arc<Value>>>;
}

/// The paths from `start_vertex` within `opts`, breadth first: every simple
/// one, or the one kept for each vertex (see [`UniqueVertices`]).
pub(super) fn walk(
    source: &impl TraversalSource,
    start_vertex: &str,
    opts: &TraversalOpts,
) -> Result<Vec<TraversalPath>> {
    if source.current() {
        let paths = walk_once(source, start_vertex, opts, true);
        // A paged writer may have moved a projected edge before its
        // evidence was read. Retry once using actual rows for every step.
        if source.current() {
            return paths;
        }
    }
    walk_once(source, start_vertex, opts, false)
}

fn walk_once<'a>(
    source: &'a impl TraversalSource,
    start_vertex: &str,
    opts: &TraversalOpts,
    projected: bool,
) -> Result<Vec<TraversalPath>> {
    let mut vertices: HashMap<String, Shared> = HashMap::new();
    let mut edges: HashMap<&'a str, Option<Shared>> = HashMap::new();
    let mut load = |key: &'a str| -> Result<Option<Shared>> {
        if let Some(edge) = edges.get(key) {
            return Ok(edge.clone());
        }
        let edge = source.edge(key)?.map(shared);
        edges.insert(key, edge.clone());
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
            let Some((path, bytes)) = path_to(&nodes, index, opts, &mut load)? else {
                // A missing projected edge invalidates this attempt.
                continue;
            };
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
        let graph = source.index();
        let outbound = (!matches!(opts.direction, Direction::Inbound))
            .then(|| graph.adjacent(&current, true))
            .into_iter()
            .flatten()
            .map(|edge| (edge, edge.to));
        // A self-loop moved since the index was built is still one step.
        let inbound = (!matches!(opts.direction, Direction::Outbound))
            .then(|| graph.adjacent(&current, false))
            .into_iter()
            .flatten()
            .filter(|edge| !matches!(opts.direction, Direction::Any) || edge.from != edge.to)
            .map(|edge| (edge, edge.from));
        for (entry, neighbor) in outbound.chain(inbound) {
            let key = entry.key.as_str();
            let (next, edge_confidence) = if projected {
                if opts
                    .min_confidence
                    .is_some_and(|min| entry.confidence < min)
                {
                    continue;
                }
                let Some(id) = neighbor else {
                    continue;
                };
                (graph.vertices[id].name.clone(), entry.confidence)
            } else {
                let Some((edge, _)) = load(key)? else {
                    continue;
                };
                let edge_confidence = confidence(&edge);
                if !edge_matches(&edge, &current, opts.direction)
                    || opts.min_confidence.is_some_and(|min| edge_confidence < min)
                {
                    continue;
                }
                let Some(next) = next_vertex(&edge, &current, opts.direction) else {
                    continue;
                };
                (next.into(), edge_confidence)
            };
            let confidence = nodes[index].confidence * edge_confidence;
            match &reached {
                None if on_path(&nodes, index, &next) => continue,
                None => {}
                Some(reached) => {
                    if let Some(&known) = reached.get(&*next) {
                        // One level down nothing is expanded yet, so a better
                        // path there can still take the vertex over.
                        if nodes[known].depth == depth + 1 && confidence > nodes[known].confidence {
                            let bytes = nodes[index].bytes.saturating_add(vertex(&next)?.1);
                            let node = &mut nodes[known];
                            (node.edge, node.parent) = (Some(key), Some(index));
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
            let (next_doc, vertex_bytes) = vertex(&next)?;
            let bytes = nodes[index].bytes.saturating_add(vertex_bytes);
            if let Some(reached) = &mut reached {
                reached.insert(next.clone(), nodes.len());
            }
            nodes.push(Node {
                vertex_id: next,
                vertex: next_doc,
                edge: Some(key),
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
    load: &mut impl FnMut(&'a str) -> Result<Option<Shared>>,
) -> Result<Option<(TraversalPath, usize)>> {
    let mut bytes = nodes[index].bytes;
    let depth = nodes[index].depth;
    let mut vertices = Vec::with_capacity(depth + 1);
    let mut edges = Vec::with_capacity(depth);
    let mut at = Some(index);
    while let Some(position) = at {
        let node = &nodes[position];
        vertices.push(node.vertex.clone());
        if let Some(key) = node.edge {
            let Some((edge, len)) = load(key)? else {
                return Ok(None);
            };
            bytes = bytes.saturating_add(len);
            edges.push(edge);
        }
        at = node.parent;
    }
    vertices.reverse();
    edges.reverse();
    let score = edges.iter().map(|edge| confidence(edge)).product::<f64>()
        * opts.path_decay.powi(depth as i32);
    Ok(Some((
        TraversalPath {
            vertices,
            edges,
            depth,
            score,
        },
        bytes,
    )))
}
