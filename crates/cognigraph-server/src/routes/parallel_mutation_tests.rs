//! Clients that change one document at the same time, over HTTP and from Lua:
//! no write that answered 200 is lost, on any storage mode and through every
//! wrapper around the store.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_auth::{Role, User};
use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};
use tokio::sync::Barrier;
use tower::ServiceExt;

use crate::state::AppState;

const CLIENTS: usize = 60;

async fn post(app: Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    // A script may write only for a user who may.
    request.extensions_mut().insert(User {
        key: "writer".into(),
        username: "writer".into(),
        role: Role::Editor,
        tenant: "acme".into(),
    });
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// Sends the request from [`CLIENTS`] tasks at once; all must answer 200.
async fn together(app: &Router, uri: &'static str, body: Value) {
    let start = Arc::new(Barrier::new(CLIENTS));
    let clients: Vec<_> = (0..CLIENTS)
        .map(|_| {
            let (app, body, start) = (app.clone(), body.clone(), start.clone());
            let request = async move {
                start.wait().await;
                post(app, uri, body).await
            };
            #[cfg(feature = "enterprise")]
            let request = crate::tenancy::CURRENT_TENANT.scope("acme".to_string(), request);
            tokio::spawn(request)
        })
        .collect();
    for client in clients {
        let (status, body) = client.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

fn stores(dir: &tempfile::TempDir) -> Vec<(&'static str, Arc<NativeBackend>)> {
    let open = |name: &str, vector, storage| {
        let path = dir.path().join(name);
        Arc::new(NativeBackend::open_with_modes(path, vector, storage, 1 << 20).unwrap())
    };
    vec![
        ("memory", Arc::new(NativeBackend::new())),
        (
            "embedded",
            open("embedded.redb", VectorMode::Embedded, StorageMode::Resident),
        ),
        (
            "sidecar",
            open("sidecar.redb", VectorMode::Sidecar, StorageMode::Resident),
        ),
        (
            "paged",
            open("paged.redb", VectorMode::Sidecar, StorageMode::Paged),
        ),
    ]
}

async fn count_up(mode: &str, state: AppState, store: &NativeBackend) {
    let app = Router::new()
        .nest("/api/query", super::query::router())
        .nest("/api/lua", super::lua::router())
        .with_state(state);
    store
        .create_document("counters", json!({"_key": "a", "n": 0}))
        .await
        .unwrap();
    let query = "FOR d IN counters FILTER d._key == @k \
        UPDATE d._key WITH {n: d.n + 1} IN counters RETURN NEW.n";
    let n = async || store.get_document("counters", "a").await.unwrap().unwrap()["n"].clone();

    let body = json!({"query": query, "bind_vars": {"k": "a"}});
    together(&app, "/api/query", body).await;
    assert_eq!(n().await, CLIENTS, "HTTP, {mode}");

    let script = format!("return graph.query([[{query}]], {{k = 'a'}})");
    together(&app, "/api/lua/execute", json!({"script": script})).await;
    assert_eq!(n().await, 2 * CLIENTS, "Lua, {mode}");

    let script = "return graph.transaction(function()
        local counter = graph.get_document('counters', 'a')
        graph.update_document('counters', 'a', { n = counter.n + 1 })
    end)";
    together(&app, "/api/lua/execute", json!({"script": script})).await;
    assert_eq!(n().await, 3 * CLIENTS, "transaction, {mode}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn no_increment_is_lost_over_http_or_from_lua() {
    let dir = tempfile::tempdir().unwrap();
    for (mode, store) in stores(&dir) {
        count_up(mode, AppState::new_shared(store.clone()), &store).await;
    }
}

#[cfg(feature = "enterprise")]
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn no_increment_is_lost_in_a_tenant() {
    use crate::tenancy::{RoutedBackend, TenantRegistry};

    let store = Arc::new(NativeBackend::new());
    let shared = store.clone();
    let registry = TenantRegistry::new(
        Box::new(move |_| Ok(shared.clone() as Arc<dyn GraphBackend>)),
        None,
    );
    let routed = Arc::new(RoutedBackend::new(Arc::new(registry)));
    count_up("tenant", AppState::new_shared(routed), &store).await;
}

#[tokio::test]
async fn control_storage_cannot_be_watched() {
    let state = AppState::new(NativeBackend::new());
    let refused = state.backend.watch_writes("_users").await.err();
    assert!(
        matches!(refused, Some(CogniGraphError::Forbidden(_))),
        "{refused:?}"
    );
}
