//! The import route accepts a snapshot body up to its limit and refuses one
//! byte more with 413, writing nothing; a snapshot larger than one body is
//! restored by importing it in parts, which apply one after another.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

const LIMIT: usize = 4096;

fn admin_user() -> User {
    User {
        username: "admin".into(),
        role: Role::Admin,
        tenant: "default".into(),
        key: "admin".into(),
    }
}

/// A one-document snapshot padded with trailing whitespace to `size` bytes.
fn body_of(size: usize, key: &str) -> Vec<u8> {
    let mut body = serde_json::to_vec(&json!({"collections": {"notes": {
        "type": "document",
        "documents": {key: {"_key": key, "text": "x".repeat(64)}}
    }}}))
    .unwrap();
    assert!(body.len() <= size);
    body.resize(size, b' ');
    body
}

async fn import(state: &AppState, body: Vec<u8>) -> StatusCode {
    let app = router_with_import_limit(LIMIT)
        .with_state(state.clone())
        .layer(Extension(admin_user()));
    let request = Request::post("/import")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    app.oneshot(request).await.unwrap().status()
}

#[tokio::test]
async fn bodies_up_to_the_limit_are_imported_and_one_byte_more_is_refused() {
    let state = AppState::new(NativeBackend::new());
    for (size, key, expected) in [
        (LIMIT - 1, "under", StatusCode::OK),
        (LIMIT, "at", StatusCode::OK),
        (LIMIT + 1, "over", StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        assert_eq!(
            import(&state, body_of(size, key)).await,
            expected,
            "{size} bytes"
        );
        let stored = state.backend.get_document("notes", key).await.unwrap();
        assert_eq!(stored.is_some(), expected == StatusCode::OK, "{size} bytes");
    }
    #[cfg(feature = "enterprise")]
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_snapshot_larger_than_one_body_is_restored_in_parts() {
    let source = NativeBackend::new();
    for i in 0..60 {
        source
            .create_document(
                "notes",
                json!({"_key": format!("n{i:02}"), "text": "y".repeat(100)}),
            )
            .await
            .unwrap();
    }
    let snapshot = source.export_snapshot().await.unwrap();
    let whole = serde_json::to_vec(&snapshot).unwrap();
    assert!(whole.len() > LIMIT, "the snapshot must not fit one body");

    let state = AppState::new(NativeBackend::new());
    assert_eq!(import(&state, whole).await, StatusCode::PAYLOAD_TOO_LARGE);

    let documents = snapshot["collections"]["notes"]["documents"]
        .as_object()
        .unwrap();
    let keys: Vec<&String> = documents.keys().collect();
    for chunk in keys.chunks(10) {
        let part: serde_json::Map<String, Value> = chunk
            .iter()
            .map(|key| ((*key).clone(), documents[key.as_str()].clone()))
            .collect();
        let body = serde_json::to_vec(&json!({"collections": {"notes": {
            "type": "document", "documents": part
        }}}))
        .unwrap();
        assert!(body.len() <= LIMIT);
        assert_eq!(import(&state, body).await, StatusCode::OK);
    }
    // Enterprise servers add their own system collections; compare the data.
    let restored = state.backend.export_snapshot().await.unwrap();
    assert_eq!(
        restored["collections"]["notes"],
        snapshot["collections"]["notes"]
    );
    #[cfg(feature = "enterprise")]
    state.jobs.shutdown().await;
}
