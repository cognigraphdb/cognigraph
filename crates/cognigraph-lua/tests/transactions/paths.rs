//! A vertex that somebody changes while the paths to it are being read, so
//! before the transaction can know which collection it is in.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use crate::hooked::{Call, Hooked, Then};
use crate::meddler::{edge, seed};
use crate::support::Host;

/// Another client changes the vertex `v/b` right after each of the first
/// `changes` traversals has read it.
struct ChangedPaths {
    changes: usize,
    traversals: Arc<AtomicUsize>,
}

#[async_trait]
impl Then for ChangedPaths {
    async fn after(&mut self, call: Call, store: &NativeBackend) {
        if call != Call::Traverse {
            return;
        }
        let traversal = self.traversals.fetch_add(1, Ordering::Relaxed);
        if traversal < self.changes {
            let merge = json!({ "n": 10 + traversal });
            store.update_document("v", "b", merge).await.unwrap();
        }
    }
}

async fn read_with(changes: usize) -> (Value, usize) {
    let store = NativeBackend::new();
    let docs = vec![
        json!({ "_key": "a", "n": 1 }),
        json!({ "_key": "b", "n": 1 }),
    ];
    seed(&store, "v", docs).await;
    edge(&store, "v/a", "v/b").await;
    let traversals = Arc::new(AtomicUsize::new(0));
    let then = ChangedPaths {
        changes,
        traversals: traversals.clone(),
    };
    let script = r#"local runs = 0
        return graph.transaction(function()
            runs = runs + 1
            local paths = graph.traverse("v/a", { edge_collection = "links" })
            local vertices = paths[#paths].vertices
            return { runs = runs, n = vertices[#vertices].n }
        end)"#;
    let answer = Host::on(Hooked::new(store, then)).answer(script).await;
    (answer, traversals.load(Ordering::Relaxed))
}

#[tokio::test]
async fn paths_are_read_again_once_their_vertices_are_watched() {
    assert_eq!(read_with(0).await, (json!({ "runs": 1, "n": 1 }), 2));
    assert_eq!(read_with(1).await, (json!({ "runs": 1, "n": 10 }), 2));
}

/// A change after that is one of something that was read.
#[tokio::test]
async fn a_later_change_runs_the_function_again() {
    assert_eq!(read_with(2).await, (json!({ "runs": 2, "n": 11 }), 4));
}
