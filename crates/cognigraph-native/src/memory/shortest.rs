//! The paths from one vertex to another, for a traversal with a target.
//!
//! The search runs on the edge indexes alone and reads the documents of the
//! paths it found. It reads the links around both ends until the paths asked
//! for are among them for certain ([`best_paths`]), and then chooses.

use std::collections::HashMap;
use std::sync::Arc;

use cognigraph_core::{
    MAX_TRAVERSAL_BYTES, PathOrder, PathTarget, PreferredPath, Result, TraversalOpts,
    TraversalPath, traversal_bytes_exceeded,
};
use serde_json::Value;

use super::helpers::confidence;
use super::shortest_gather::{Wanted, best_paths};
use super::shortest_links::Links;
use super::traversal::{EdgeId, TraversalSource, edge_document};

/// The paths from `start` to `target` that `opts` ask for, the best first.
pub(super) fn paths(
    source: &impl TraversalSource,
    start: &str,
    target: &PathTarget,
    opts: &TraversalOpts,
) -> Result<Vec<TraversalPath>> {
    let mut links = Links::new(start, opts);
    let found = if start == target.vertex {
        // The path without an edge is the only one that repeats no vertex.
        Vec::from_iter((opts.min_depth == 0).then(Vec::new))
    } else {
        let wanted = Wanted {
            start: links.number(start),
            target: links.number(&target.vertex),
            k: target.k,
            most: opts.max_depth as usize,
            order: PathOrder::of(opts),
            walked: target.prefer == PreferredPath::Steps,
        };
        best_paths(source, &mut links, &wanted)?
    };
    let mut documents = Documents {
        source,
        start,
        opts,
        vertices: HashMap::new(),
        edges: HashMap::new(),
        bytes: 0,
    };
    found
        .iter()
        .map(|path| documents.path(&links, path))
        .collect()
}

/// A document and the length of its JSON text.
type Shared = (Arc<Value>, usize);

/// The documents of the paths, each read once.
struct Documents<'a, S> {
    source: &'a S,
    start: &'a str,
    opts: &'a TraversalOpts,
    vertices: HashMap<&'a str, Shared>,
    edges: HashMap<EdgeId<'a>, Shared>,
    /// What the paths have together, a document on several of them each time.
    bytes: usize,
}

impl<'a, S: TraversalSource> Documents<'a, S> {
    fn path(&mut self, links: &Links<'a>, path: &[u32]) -> Result<TraversalPath> {
        let mut vertices = vec![self.vertex(self.start)?];
        let mut edges = Vec::with_capacity(path.len());
        for link in path {
            let link = links.link(*link);
            edges.push(self.edge(link.step.id())?);
            vertices.push(self.vertex(links.name(link.to))?);
        }
        let depth = edges.len();
        let score = edges.iter().map(|edge| confidence(edge)).product::<f64>()
            * self.opts.path_decay.powi(depth as i32);
        Ok(TraversalPath {
            vertices,
            edges,
            depth,
            score,
        })
    }

    fn vertex(&mut self, id: &'a str) -> Result<Arc<Value>> {
        let found = match self.vertices.get(id) {
            Some(found) => found.clone(),
            None => {
                let found = shared(self.source.vertex(id)?);
                self.vertices.insert(id, found.clone());
                found
            }
        };
        self.take(found)
    }

    fn edge(&mut self, id: EdgeId<'a>) -> Result<Arc<Value>> {
        let found = match self.edges.get(&id) {
            Some(found) => found.clone(),
            None => {
                let found = shared(edge_document(self.source, id, self.opts)?);
                self.edges.insert(id, found.clone());
                found
            }
        };
        self.take(found)
    }

    fn take(&mut self, (document, bytes): Shared) -> Result<Arc<Value>> {
        self.bytes = self.bytes.saturating_add(bytes);
        match self.bytes > MAX_TRAVERSAL_BYTES {
            true => Err(traversal_bytes_exceeded(self.start, self.opts)),
            false => Ok(document),
        }
    }
}

fn shared(document: Arc<Value>) -> Shared {
    let bytes = cognigraph_core::json_text_len(&document);
    (document, bytes)
}
