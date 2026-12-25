//! `graph.batch` takes as many operations as the HTTP route.

use std::sync::Arc;

use cognigraph_core::{GraphBackend, MAX_BATCH_OPS};
use cognigraph_lua::LuaEngine;
use cognigraph_native::NativeBackend;
use tokio::runtime::Handle;

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_over_the_limit_is_refused_and_writes_nothing() {
    let backend = Arc::new(NativeBackend::new());
    let shared = backend.clone();
    let handle = Handle::current();
    let (at_the_limit, over) = tokio::task::spawn_blocking(move || {
        let engine = LuaEngine::with_backend_mode(shared, handle, true).unwrap();
        let run = |collection: &str, count: usize| {
            engine
                .execute(&format!(
                    r#"local ops = {{}}
                   for i = 1, {count} do
                       ops[i] = {{ op = "insert", collection = "{collection}", doc = {{ n = i }} }}
                   end
                   return #graph.batch(ops)"#
                ))
                .map_err(|error| error.to_string())
        };
        (run("full", MAX_BATCH_OPS), run("over", MAX_BATCH_OPS + 1))
    })
    .await
    .unwrap();
    assert_eq!(at_the_limit.unwrap(), MAX_BATCH_OPS);
    let over = over.unwrap_err();
    assert!(
        over.contains("graph.batch: ")
            && over.contains("a batch may carry at most 10000 operations, got 10001"),
        "{over}"
    );
    assert!(backend.list_documents("over", None, None).await.is_err());
}
