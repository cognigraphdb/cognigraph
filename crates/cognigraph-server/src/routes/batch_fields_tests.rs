//! A batch with a field that an operation does not have is refused. Without
//! that an insert with its `key` beside `doc` is stored under a key that
//! nobody chose, and the answer is 200.

use super::*;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn post(state: &AppState, body: &Value) -> (StatusCode, String) {
    let request = Request::post("/")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let app = router().with_state(state.clone());
    let answer = app.oneshot(request).await.unwrap();
    let status = answer.status();
    let bytes = to_bytes(answer.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn a_field_that_the_operation_does_not_have_is_refused_by_name() {
    let state = AppState::new(NativeBackend::new());
    let good = json!({"op": "insert", "collection": "notes", "doc": {"_key": "first"}});
    for (operation, field) in [
        (
            json!({"op": "insert", "collection": "notes", "key": "a", "doc": {}}),
            "key",
        ),
        (
            json!({"op": "upsert", "collection": "notes", "key": "a", "doc": {}}),
            "key",
        ),
        (
            json!({"op": "update", "collection": "notes", "key": "first", "merge": {}, "doc": {}}),
            "doc",
        ),
        (
            json!({"op": "replace", "collection": "notes", "key": "first", "doc": {}, "merge": {}}),
            "merge",
        ),
        (
            json!({"op": "delete", "collection": "notes", "key": "first", "doc": {}}),
            "doc",
        ),
    ] {
        let (status, text) = post(&state, &json!({"ops": [good, operation]})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
        assert!(text.contains(&format!("unknown field `{field}`")), "{text}");
    }
    let (status, text) = post(&state, &json!({"ops": [good], "invalidates": ["notes"]})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    assert!(text.contains("unknown field `invalidates`"), "{text}");

    let first = state.backend.get_document("notes", "first").await;
    assert!(first.unwrap_or(None).is_none(), "a refused batch wrote");
}

#[tokio::test]
async fn every_operation_is_taken_with_the_fields_it_has() {
    let state = AppState::new(NativeBackend::new());
    let ops = json!([
        {"op": "insert", "collection": "notes", "doc": {"_key": "a", "n": 1}},
        {"op": "update", "collection": "notes", "key": "a", "merge": {"n": 2}},
        {"op": "upsert", "collection": "notes", "doc": {"_key": "a", "seen": true}},
        {"op": "insert", "collection": "notes", "doc": {"_key": "b"}},
        {"op": "replace", "collection": "notes", "key": "b", "doc": {"n": 3}},
        {"op": "insert", "collection": "notes", "doc": {"_key": "c"}},
        {"op": "delete", "collection": "notes", "key": "c"},
    ]);
    let (status, text) = post(&state, &json!({"ops": ops, "invalidate": ["notes"]})).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let stored = async |key: &str| state.backend.get_document("notes", key).await.unwrap();
    let a = stored("a").await.unwrap();
    assert_eq!((&a["n"], &a["seen"]), (&json!(2), &json!(true)));
    assert_eq!(stored("b").await.unwrap()["n"], 3);
    assert!(stored("c").await.is_none());
}
