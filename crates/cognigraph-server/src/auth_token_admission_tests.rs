//! A request with an API token that does not exist is refused without the
//! process-wide tenant lifecycle lock, so an unauthenticated caller cannot
//! queue behind (or hold up) tenant lifecycle work. A valid token is still
//! admitted under the lock.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::middleware;
use axum::routing::get;
use cognigraph_auth::{AuthProvider, Role, Scope};
use cognigraph_native::NativeBackend;
use tower::ServiceExt;

use super::{ScopePolicy, check};
use crate::state::AppState;

async fn app() -> (AppState, Router, String) {
    let backend = Arc::new(NativeBackend::new());
    let auth = Arc::new(AuthProvider::new(backend.clone()).await.unwrap());
    let user = auth
        .create_user("reader", "synthetic-reader-password", Role::Viewer)
        .await
        .unwrap();
    let token = auth.create_token(&user.key, "t", None).await.unwrap().token;
    let mut state = AppState::new_shared(backend);
    state.auth = Some(auth);
    let policy = ScopePolicy {
        read: Scope::DocumentsRead,
        write: Scope::DocumentsRead,
    };
    let app = Router::new()
        .route("/", get(|| async { StatusCode::OK }))
        .route_layer(middleware::from_fn_with_state(
            (state.clone(), policy),
            check,
        ));
    (state, app, token)
}

fn request(token: &str) -> Request<Body> {
    Request::get("/")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn an_unknown_api_token_is_refused_while_the_lifecycle_lock_is_held() {
    let (state, app, token) = app().await;
    let held = state.tenant_lifecycle_lock.lock().await;
    for unknown in ["cg_not-a-token", &format!("{token}x")] {
        let answer = tokio::time::timeout(
            Duration::from_secs(5),
            app.clone().oneshot(request(unknown)),
        )
        .await
        .expect("the refusal waited for the lifecycle lock")
        .unwrap();
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
    }
    // A valid token is admitted under the lock, so it waits for it.
    let waiting = tokio::spawn(app.clone().oneshot(request(&token)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !waiting.is_finished(),
        "a valid token was admitted without the lock"
    );
    drop(held);
    assert_eq!(waiting.await.unwrap().unwrap().status(), StatusCode::OK);
    shut_down(&state).await;
}

#[tokio::test]
async fn a_token_revoked_while_its_request_waited_for_the_lock_is_refused() {
    let (state, app, token) = app().await;
    let auth = state.auth.clone().unwrap();
    let held = state.tenant_lifecycle_lock.lock().await;
    let waiting = tokio::spawn(app.clone().oneshot(request(&token)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let user = auth.validate_token(&token).await.unwrap();
    let key = auth.list_tokens(&user.key).await.unwrap()[0]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(auth.revoke_token(&key).await.unwrap());
    drop(held);
    assert_eq!(
        waiting.await.unwrap().unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    shut_down(&state).await;
}

async fn shut_down(state: &AppState) {
    #[cfg(feature = "enterprise")]
    state.jobs.shutdown().await;
    #[cfg(not(feature = "enterprise"))]
    let _ = state;
}
