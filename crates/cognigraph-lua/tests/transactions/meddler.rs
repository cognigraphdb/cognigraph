//! Another client that acts at an exact moment: when the script calls
//! `graph.embed`, whose text says what to do.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cognigraph_core::{BatchOp, GraphBackend};
use serde_json::{Value, json};

use crate::support::Host;

/// Runs the batch that the text of `graph.embed` holds, for the first `times`
/// calls only.
pub fn meddling(mut host: Host, times: usize) -> Host {
    let (store, calls) = (host.store.clone(), Arc::new(AtomicUsize::new(0)));
    host.embedder = Some(Arc::new(move |text| {
        let (store, call) = (store.clone(), calls.fetch_add(1, Ordering::Relaxed));
        Box::pin(async move {
            if call < times {
                let ops: Vec<BatchOp> = serde_json::from_str(&text).unwrap();
                store.execute_batch(ops).await?;
            }
            Ok(vec![1.0])
        })
    }));
    host
}

pub async fn seed(store: &dyn GraphBackend, collection: &str, docs: Vec<Value>) {
    for doc in docs {
        store.create_document(collection, doc).await.unwrap();
    }
}

pub async fn edge(store: &dyn GraphBackend, from: &str, to: &str) {
    let edge = json!({ "_from": from, "_to": to, "_key": format!("{}-{}", &from[2..], &to[2..]) });
    store.create_edge("links", edge).await.unwrap();
}

pub async fn stored(host: &Host, collection: &str, key: &str) -> Value {
    let found = host.store.get_document(collection, key).await.unwrap();
    found.unwrap_or_default()
}
