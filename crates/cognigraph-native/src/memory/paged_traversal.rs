//! Traversal over a paged store: the shared search over the indexes, the edges
//! and the vertices of one moment.

use std::sync::Arc;

use cognigraph_core::{Result, TraversalOpts, TraversalPath};
use serde_json::{Value, json};

use super::NativeBackend;
use super::adjacency::AdjacencyIndex;
use super::paged_read::PagedRead;
use super::traversal::{EdgeId, TraversalSource, paths};

impl NativeBackend {
    pub(super) fn traverse_paged(
        &self,
        start_vertex: &str,
        opts: &TraversalOpts,
    ) -> Result<Vec<TraversalPath>> {
        let names = opts.edges.iter().map(|edges| edges.collection.as_str());
        let edges: Vec<&str> = names.collect();
        let (state, indexes) = self.read_with_adjacency(&edges)?;
        let read = self.paged_read(&state)?;
        drop(state);
        #[cfg(test)]
        self.pause_paged_test(super::paged_tests::PausePoint::TraversalEdges);
        let source = PagedSource {
            read,
            indexes,
            edges,
        };
        paths(&source, start_vertex, opts)
    }
}

struct PagedSource<'a> {
    read: PagedRead<'a>,
    /// Of each listed edge collection, its index and its name.
    indexes: Vec<Arc<AdjacencyIndex>>,
    edges: Vec<&'a str>,
}

impl TraversalSource for PagedSource<'_> {
    fn vertex(&self, vertex_id: &str) -> Result<Arc<Value>> {
        let found = match vertex_id.split_once('/') {
            Some((collection, key)) => self.read.document(collection, key)?,
            None => None,
        };
        Ok(found.unwrap_or_else(|| Arc::new(json!({ "_id": vertex_id }))))
    }

    fn indexes(&self) -> &[Arc<AdjacencyIndex>] {
        &self.indexes
    }

    fn edge(&self, (place, key): EdgeId) -> Result<Option<Arc<Value>>> {
        self.read.document(self.edges[place], key)
    }
}
