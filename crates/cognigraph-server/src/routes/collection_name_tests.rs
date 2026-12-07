//! The HTTP write paths that create a collection implicitly answer 400 for
//! a name no document id can address (empty, or containing `/`) and leave
//! no such collection in the catalog.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::state::AppState;

struct UnitVectors;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for UnitVectors {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

async fn post(app: &Router, path: &str, body: Value) -> (StatusCode, String) {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn implicit_creation_refuses_unaddressable_names_on_every_write_route() {
    let state = AppState::new(NativeBackend::new()).with_embedder(UnitVectors);
    let backend = state.backend.clone();
    let app = Router::new()
        .nest("/api/documents", super::documents::router())
        .nest("/api/batch", super::batch::router())
        .nest("/api/graph", super::graph::router())
        .with_state(state);
    for key in ["a", "b"] {
        backend
            .create_document("docs", json!({"_key": key}))
            .await
            .unwrap();
    }

    for name in ["", "a/b"] {
        let attempts = [
            ("/api/documents", json!({"collection": name, "x": 1})),
            (
                "/api/batch",
                json!({"ops": [{"op": "insert", "collection": name, "doc": {"_key": "k"}}]}),
            ),
            (
                "/api/documents/embed",
                json!({"collection": name, "items": [{"_key": "k", "text": "hello"}]}),
            ),
            (
                "/api/graph/relationships",
                json!({"collection": name, "from": "docs/a", "to": "docs/b", "relation_type": "knows"}),
            ),
        ];
        for (path, body) in attempts {
            let (status, text) = post(&app, path, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {name:?}: {text}");
            assert!(
                text.contains("collection names must be non-empty"),
                "{path} {name:?}: {text}"
            );
        }
    }
    let names: Vec<String> = backend
        .list_collections()
        .await
        .unwrap()
        .into_iter()
        .map(|info| info.name)
        .collect();
    assert_eq!(names, vec!["docs".to_string()]);
}
