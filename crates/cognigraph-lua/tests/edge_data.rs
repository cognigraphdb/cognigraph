//! `graph.upsert_edge` data: an empty table and a table with fields are an
//! object; a scalar is refused and nothing is written.

use std::sync::Arc;

use cognigraph_core::GraphBackend;
use cognigraph_lua::LuaEngine;
use cognigraph_native::NativeBackend;

async fn run(backend: Arc<NativeBackend>, script: &str) -> Result<serde_json::Value, String> {
    let handle = tokio::runtime::Handle::current();
    let script = script.to_string();
    tokio::task::spawn_blocking(move || {
        let engine = LuaEngine::with_backend_mode(backend, handle, true).unwrap();
        engine.execute(&script).map_err(|error| error.to_string())
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn edge_data_is_an_object_and_a_scalar_is_refused() {
    let backend = Arc::new(NativeBackend::new());
    for data in ["{}", "{ weight = 2 }"] {
        let script = format!(
            r#"return graph.upsert_edge("docs/a", "docs/b", "links", {data}, {{ edge_collection = "links" }})"#
        );
        let edge = run(backend.clone(), &script).await.unwrap();
        assert_eq!(edge["_from"], "docs/a", "{data}");
    }
    let error = run(
        backend.clone(),
        r#"return graph.upsert_edge("docs/a", "docs/c", "links", 42, { edge_collection = "links" })"#,
    )
    .await
    .unwrap_err();
    assert!(
        error.contains("`data` must be a table, not a number"),
        "{error}"
    );
    let edges = backend.list_documents("links", None, None).await.unwrap();
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert_eq!(edges[0]["weight"], 2);
}
