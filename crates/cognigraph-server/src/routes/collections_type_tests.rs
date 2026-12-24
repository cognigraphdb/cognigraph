//! A collection keeps the type it was created with: creating it again with
//! the other type is refused with 409 naming the stored type, and a write of
//! the other kind is refused in the catalog's words. Checked against the
//! resident memory backend and a paged store.

use super::*;
use cognigraph_core::GraphBackend;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

/// The resident backend, and a paged store (kept alive by its directory).
fn backends() -> Vec<(&'static str, NativeBackend, Option<tempfile::TempDir>)> {
    let dir = tempfile::tempdir().unwrap();
    let paged = NativeBackend::open_with_modes(
        dir.path().join("store.redb"),
        VectorMode::Sidecar,
        StorageMode::Paged,
        0,
    )
    .unwrap();
    vec![
        ("resident", NativeBackend::new(), None),
        ("paged", paged, Some(dir)),
    ]
}

async fn make(state: &AppState, name: &str, kind: &str) -> Result<Json<Value>, AppError> {
    create(
        State(state.clone()),
        Json(CreateRequest {
            name: name.into(),
            collection_type: Some(kind.into()),
        }),
    )
    .await
}

#[tokio::test]
async fn creating_an_existing_collection_with_the_other_type_is_a_conflict() {
    for (mode, backend, _dir) in backends() {
        let state = AppState::new(backend);
        for (name, stored, requested, said) in [
            (
                "notes",
                "document",
                "edge",
                "is a document collection, not an edge collection",
            ),
            (
                "links",
                "edge",
                "document",
                "is an edge collection, not a document collection",
            ),
        ] {
            let Json(made) = make(&state, name, stored).await.unwrap();
            assert_eq!(made["collection_type"], stored, "{mode}");
            let err = make(&state, name, requested).await.unwrap_err();
            assert!(
                matches!(err.0, CogniGraphError::DocumentConflict(_)),
                "{mode} {name}: {:?}",
                err.0
            );
            let message = err.0.to_string();
            assert!(
                message.contains(&format!("`{name}` {said}")),
                "{mode}: {message}"
            );
            // The same type again stays idempotent.
            let Json(again) = make(&state, name, stored).await.unwrap();
            assert_eq!(again["collection_type"], stored, "{mode}");
        }
        let Json(catalog) = list(State(state.clone())).await.unwrap();
        let types: Vec<(String, String)> = catalog["collections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["name"].as_str().unwrap().to_string(),
                    c["collection_type"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert!(
            types.contains(&("notes".into(), "document".into())),
            "{mode}: {types:?}"
        );
        assert!(
            types.contains(&("links".into(), "edge".into())),
            "{mode}: {types:?}"
        );
    }
}

#[tokio::test]
async fn a_write_of_the_other_kind_is_refused_in_the_catalog_s_words() {
    for (mode, backend, _dir) in backends() {
        backend
            .ensure_collection("notes", cognigraph_core::CollectionType::Document)
            .await
            .unwrap();
        backend
            .ensure_collection("links", cognigraph_core::CollectionType::Edge)
            .await
            .unwrap();
        backend
            .create_document("notes", json!({"_key": "a"}))
            .await
            .unwrap();
        let edge = backend
            .create_edge("notes", json!({"_from": "notes/a", "_to": "notes/a"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            edge.contains("collection `notes` is a document collection, not an edge collection"),
            "{mode}: {edge}"
        );
        let document = backend
            .create_document("links", json!({"_key": "b"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            document
                .contains("collection `links` is an edge collection, not a document collection"),
            "{mode}: {document}"
        );
    }
}

/// What `POST /api/collections` answers to a body, status and text.
async fn post(state: &AppState, body: Value) -> (u16, String) {
    use axum::body::{Body, to_bytes};
    use tower::ServiceExt;

    let request = axum::http::Request::post("/")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let answer = router().with_state(state.clone()).oneshot(request);
    let answer = answer.await.unwrap();
    let status = answer.status().as_u16();
    let text = to_bytes(answer.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(text.to_vec()).unwrap())
}

#[tokio::test]
async fn a_field_the_route_does_not_know_creates_nothing() {
    let state = AppState::new(NativeBackend::new());
    for (body, field) in [
        // A snapshot calls the type of a collection `type`.
        (json!({"name": "links", "type": "edge"}), "type"),
        (json!({"name": "links", "type": "document"}), "type"),
        (json!({"name": "links", "type": null}), "type"),
        (
            json!({"name": "links", "collection_type": "edge", "type": "edge"}),
            "type",
        ),
        (
            json!({"name": "links", "collectionType": "edge"}),
            "collectionType",
        ),
        (json!({"name": "links", "indexes": []}), "indexes"),
    ] {
        let (status, text) = post(&state, body.clone()).await;
        assert_eq!(status, 422, "{body}: {text}");
        let told = format!("unknown field `{field}`, expected `name` or `collection_type`");
        assert!(text.contains(&told), "{body}: {text}");
        assert!(state.backend.list_collections().await.unwrap().is_empty());
    }
    let (status, text) = post(&state, json!({"name": "links", "collection_type": "edge"})).await;
    assert_eq!((status, text.contains("\"edge\"")), (200, true), "{text}");
    let (status, text) = post(&state, json!({"name": "notes", "collection_type": null})).await;
    assert_eq!(
        (status, text.contains("\"document\"")),
        (200, true),
        "{text}"
    );
}
