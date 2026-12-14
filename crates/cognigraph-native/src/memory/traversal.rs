//! The breadth-first traversal shared by resident and paged storage.
//!
//! The search keeps one node per expanded path: its vertex, the edge that
//! reached it and a pointer to its parent. Vertex and edge documents are
//! materialised once per traversal and shared (`Arc`) by every path that
//! passes through them, so a document on many paths costs one copy, not one
//! per path and position. The path budget counts expansions as before; the
//! byte budget counts the JSON text of each returned path's documents.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use cognigraph_core::{
    Direction, MAX_TRAVERSAL_BYTES, MAX_TRAVERSAL_PATHS, Result, TraversalOpts, TraversalPath,
};
use serde_json::Value;

use super::AdjacencyIndex;
use super::helpers::{confidence, edge_matches, next_vertex};

/// A shared document and the length of its JSON text.
type Shared = (Arc<Value>, usize);

struct Node {
    vertex_id: String,
    vertex: Arc<Value>,
    edge: Option<Arc<Value>>,
    parent: Option<usize>,
    depth: usize,
    /// JSON bytes of every vertex and edge from the start to this node.
    bytes: usize,
}

/// Where the walk reads its documents from.
pub(super) trait TraversalSource {
    /// The vertex document for `vertex_id`; a placeholder when it is
    /// absent, an error when it exists and cannot be read.
    fn vertex(&self, vertex_id: &str) -> Result<Value>;
    /// Keys of the edges to follow from `vertex_id`, in expansion order.
    fn edge_keys(&self, vertex_id: &str) -> Vec<String>;
    /// The edge document for `key`, if it still exists.
    fn edge(&self, key: &str) -> Result<Option<Value>>;
}

/// Every path from `start_vertex` within `opts`, breadth first, in the order
/// the per-path copying traversal returned them.
pub(super) fn walk(
    source: &impl TraversalSource,
    start_vertex: &str,
    opts: &TraversalOpts,
) -> Result<Vec<TraversalPath>> {
    let mut vertices: HashMap<String, Shared> = HashMap::new();
    let mut edges: HashMap<String, Option<Shared>> = HashMap::new();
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
        vertex_id: start_vertex.to_string(),
        vertex: start,
        edge: None,
        parent: None,
        depth: 0,
        bytes: start_bytes,
    }];
    let mut queue = VecDeque::from([0usize]);
    let mut paths = Vec::new();
    let (mut expanded, mut returned_bytes) = (0usize, 0usize);

    while let Some(index) = queue.pop_front() {
        let depth = nodes[index].depth;
        if depth >= opts.min_depth as usize && depth <= opts.max_depth as usize {
            returned_bytes = returned_bytes.saturating_add(nodes[index].bytes);
            if returned_bytes > MAX_TRAVERSAL_BYTES {
                return Err(cognigraph_core::traversal_bytes_exceeded(start_vertex));
            }
            paths.push(path_to(&nodes, index, opts));
        }
        if depth >= opts.max_depth as usize {
            continue;
        }
        let current = nodes[index].vertex_id.clone();
        let keys = source.edge_keys(&current);
        // In any direction a self-loop is listed among both the outbound and
        // the inbound edges of its vertex. Unmoved it leads back onto the
        // path and is skipped; moved since the index was taken, it is read
        // with its new endpoints, so each listing would give the same step.
        // One edge is one step: each key is followed once per expansion.
        let mut followed: HashSet<&str> = HashSet::new();
        for key in &keys {
            if matches!(opts.direction, Direction::Any) && !followed.insert(key) {
                continue;
            }
            let edge = match edges.get(key) {
                Some(edge) => edge.clone(),
                None => {
                    let edge = source.edge(key)?.map(shared);
                    edges.insert(key.clone(), edge.clone());
                    edge
                }
            };
            let Some((edge, edge_bytes)) = edge else {
                continue;
            };
            // The adjacency index can predate the edge read: an edge moved
            // since then is read with its new endpoints, which may not
            // touch this vertex. Such a step never existed.
            if !edge_matches(&edge, &current, opts.direction) {
                continue;
            }
            if opts
                .min_confidence
                .is_some_and(|min_confidence| confidence(&edge) < min_confidence)
            {
                continue;
            }
            let Some(next) = next_vertex(&edge, &current, opts.direction) else {
                continue;
            };
            if on_path(&nodes, index, &next) {
                continue;
            }
            expanded += 1;
            if expanded > MAX_TRAVERSAL_PATHS {
                return Err(cognigraph_core::traversal_budget_exceeded(start_vertex));
            }
            let (next_doc, vertex_bytes) = vertex(&next)?;
            let bytes = nodes[index]
                .bytes
                .saturating_add(edge_bytes)
                .saturating_add(vertex_bytes);
            nodes.push(Node {
                vertex_id: next,
                vertex: next_doc,
                edge: Some(edge),
                parent: Some(index),
                depth: depth + 1,
                bytes,
            });
            queue.push_back(nodes.len() - 1);
        }
    }
    Ok(paths)
}

fn shared(document: Value) -> Shared {
    let bytes = cognigraph_core::json_text_len(&document);
    (Arc::new(document), bytes)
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

fn path_to(nodes: &[Node], index: usize, opts: &TraversalOpts) -> TraversalPath {
    let depth = nodes[index].depth;
    let mut vertices = Vec::with_capacity(depth + 1);
    let mut edges = Vec::with_capacity(depth);
    let mut at = Some(index);
    while let Some(position) = at {
        let node = &nodes[position];
        vertices.push(node.vertex.clone());
        if let Some(edge) = &node.edge {
            edges.push(edge.clone());
        }
        at = node.parent;
    }
    vertices.reverse();
    edges.reverse();
    let score = edges.iter().map(|edge| confidence(edge)).product::<f64>()
        * opts.path_decay.powi(depth as i32);
    TraversalPath {
        vertices,
        edges,
        depth,
        score,
    }
}

/// Keys of the edges at `vertex_id` in `direction`: outbound first, then
/// inbound, each in the adjacency index's order.
pub(super) fn adjacent_keys(
    index: &AdjacencyIndex,
    vertex_id: &str,
    direction: Direction,
) -> Vec<String> {
    let mut keys = Vec::new();
    if matches!(direction, Direction::Outbound | Direction::Any) {
        keys.extend(index.from.get(vertex_id).into_iter().flatten().cloned());
    }
    if matches!(direction, Direction::Inbound | Direction::Any) {
        keys.extend(index.to.get(vertex_id).into_iter().flatten().cloned());
    }
    keys
}
