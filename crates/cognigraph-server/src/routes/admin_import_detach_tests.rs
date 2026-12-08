//! A snapshot import runs to its end once it has started, whatever happens to
//! the request: a client that disconnects, or the server's request deadline,
//! must not leave the tenant's job queue paused or the import unfinished.

use axum::body::Body;
use axum::http::Request;
use cognigraph_native::NativeBackend;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

use super::*;

fn admin_user() -> User {
    User {
        username: "admin".into(),
        role: Role::Admin,
        tenant: "default".into(),
        key: "admin".into(),
    }
}

async fn eventually(mut condition: impl FnMut() -> bool) -> bool {
    for _ in 0..500 {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn an_import_whose_request_is_dropped_still_finishes_and_resumes_jobs() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    state.jobs.pause_worker_claims();
    // A promotion operation in progress keeps the import waiting after it
    // has paused the queue.
    let promotion = state.promotions.transition_lock.lock("default").await;
    let snapshot = json!({"collections": {"bulk": {"type": "document", "documents": {
        "d1": {"text": "imported"}
    }}}});
    let app = router()
        .with_state(state.clone())
        .layer(Extension(admin_user()));
    let request = Request::post("/import")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&snapshot).unwrap()))
        .unwrap();
    let request = tokio::spawn(app.oneshot(request));
    assert!(
        eventually(|| state.jobs.tenant_paused("default")).await,
        "the import pauses the queue"
    );
    // The client goes away, then the promotion operation ends.
    request.abort();
    let _ = request.await;
    drop(promotion);
    assert!(
        eventually(|| !state.jobs.tenant_paused("default")).await,
        "a dropped import must not leave the queue paused"
    );
    assert!(
        state
            .managed_backend
            .get_document("bulk", "d1")
            .await
            .unwrap()
            .is_some(),
        "the import ran to its end"
    );
}

/// The import's own task acts for the tenant that made the request: it pauses
/// and resumes that tenant's queue, not the default tenant's.
#[tokio::test]
async fn the_import_task_acts_for_the_requesting_tenant() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    state.jobs.pause_worker_claims();
    let promotion = state.promotions.transition_lock.lock("acme").await;
    let snapshot = json!({"collections": {"bulk": {"type": "document", "documents": {
        "d1": {"text": "imported"}
    }}}});
    let mut admin = admin_user();
    admin.tenant = "acme".into();
    let app = router().with_state(state.clone()).layer(Extension(admin));
    let request = Request::post("/import")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&snapshot).unwrap()))
        .unwrap();
    let request = tokio::spawn(
        crate::tenancy::CURRENT_TENANT.scope("acme".to_string(), app.oneshot(request)),
    );
    assert!(
        eventually(|| state.jobs.tenant_paused("acme")).await,
        "the import pauses the requesting tenant's queue"
    );
    assert!(!state.jobs.tenant_paused("default"));
    drop(promotion);
    let response = request.await.unwrap().unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert!(!state.jobs.tenant_paused("acme"));
}
