//! The import route gives a snapshot document that leaves out its identity
//! the one its place in the snapshot names, so search returns it, and refuses
//! a document that states another identity with 400, naming it and writing
//! nothing. A refusal is the caller's mistake, not a damaged store: the next
//! import goes through.

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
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

async fn import(state: &AppState, snapshot: Value) -> (StatusCode, Value) {
    let app = router()
        .with_state(state.clone())
        .layer(Extension(admin_user()));
    let request = Request::post("/import")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&snapshot).unwrap()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_document_without_identity_is_imported_with_it_and_found_by_search() {
    let state = AppState::new(NativeBackend::new());
    let (status, body) = import(
        &state,
        json!({"collections": {"notes": {"type": "document", "documents": {
            "a": {"text": "needle"},
            "b": {"_key": "b", "text": "needle"},
        }}}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ids: Vec<Value> = state
        .backend
        .text_search("notes", "needle", &["text".to_string()], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|hit| hit.document["_id"].clone())
        .collect();
    assert_eq!(ids, [json!("notes/a"), json!("notes/b")]);
    #[cfg(feature = "enterprise")]
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_document_that_states_another_identity_is_refused_and_nothing_is_written() {
    let state = AppState::new(NativeBackend::new());
    let (status, body) = import(
        &state,
        json!({"collections": {
            "aaa": {"type": "document", "documents": {"ok": {"text": "fine"}}},
            "notes": {"type": "document", "documents": {"x": {"_id": "notes/y"}}},
        }}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"].as_str().unwrap_or_default();
    assert!(
        message.contains("`x`") && message.contains("`notes`") && message.contains("`_id`"),
        "{body}"
    );
    for collection in ["aaa", "notes"] {
        let key = if collection == "aaa" { "ok" } else { "x" };
        assert!(
            state
                .backend
                .get_document(collection, key)
                .await
                .unwrap_or(None)
                .is_none(),
            "{collection}/{key} was written"
        );
    }
    // Enterprise: a refusal is not a promotion integrity failure, so it does
    // not fence the tenant's promotions.
    #[cfg(feature = "enterprise")]
    assert!(
        state.promotions.health().is_ok(),
        "{:?}",
        state.promotions.health()
    );
    // The refusal leaves the tenant able to import.
    let (status, body) = import(
        &state,
        json!({"collections": {"notes": {"type": "document", "documents": {"x": {}}}}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    #[cfg(feature = "enterprise")]
    state.jobs.shutdown().await;
}
