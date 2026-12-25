//! `POST /api/graph/traverse` over several edge collections, and with each
//! vertex once.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::state::AppState;

/// `a` knows `b` and `c`, both know `d`; `b` works at `x`, and so does `e`.
async fn state() -> AppState {
    let state = AppState::new(NativeBackend::new());
    for key in ["a", "b", "c", "d", "e", "x"] {
        let vertex = json!({ "_key": key });
        state.backend.create_document("v", vertex).await.unwrap();
    }
    for (collection, from, to, confidence) in [
        ("knows", "a", "b", 0.5),
        ("knows", "a", "c", 0.9),
        ("knows", "b", "d", 1.0),
        ("knows", "c", "d", 1.0),
        ("works_at", "b", "x", 1.0),
        ("works_at", "e", "x", 1.0),
    ] {
        let edge = json!({
            "_from": format!("v/{from}"), "_to": format!("v/{to}"), "confidence": confidence
        });
        state.backend.create_edge(collection, edge).await.unwrap();
    }
    state
}

async fn post(state: &AppState, body: &Value) -> (StatusCode, String) {
    let app = Router::new()
        .nest("/api/graph", super::router())
        .with_state(state.clone());
    let request = Request::post("/api/graph/traverse")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let answer = app.oneshot(request).await.unwrap();
    let status = answer.status();
    let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await;
    (status, String::from_utf8(bytes.unwrap().to_vec()).unwrap())
}

/// The keys along each path, sorted.
async fn paths(state: &AppState, options: Value) -> Vec<String> {
    let mut body = json!({ "start_vertex": "v/a" });
    body.as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    let (status, text) = post(state, &body).await;
    assert_eq!(status, StatusCode::OK, "{options}: {text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    let results = answer["results"].as_array().unwrap();
    assert_eq!(answer["count"], json!(results.len()));
    let mut paths: Vec<String> = results
        .iter()
        .map(|path| {
            let vertices = path["vertices"].as_array().unwrap();
            vertices
                .iter()
                .map(|v| v["_key"].as_str().unwrap())
                .collect()
        })
        .collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn a_path_can_change_from_one_collection_to_another() {
    let state = state().await;
    for (options, expected) in [
        (
            json!({ "edge_collection": "knows" }),
            vec!["ab", "abd", "ac", "acd"],
        ),
        (
            json!({ "edge_collections": ["knows"] }),
            vec!["ab", "abd", "ac", "acd"],
        ),
        (
            json!({ "edge_collections": ["knows", "works_at"] }),
            vec!["ab", "abd", "abx", "ac", "acd"],
        ),
        // Each in a direction of its own: colleagues of people `a` knows.
        (
            json!({ "edge_collections": ["knows", { "edge_collection": "works_at", "direction": "any" }] }),
            vec!["ab", "abd", "abx", "abxe", "ac", "acd"],
        ),
        // The limits hold for the traversal as a whole.
        (
            json!({ "edge_collections": ["knows", "works_at"], "max_depth": 1 }),
            vec!["ab", "ac"],
        ),
        (
            json!({ "edge_collections": ["knows", "works_at"], "min_confidence": 0.8 }),
            vec!["ac", "acd"],
        ),
        // Null is the same as leaving it out.
        (
            json!({ "edge_collection": null, "edge_collections": ["works_at"] }),
            vec![],
        ),
        (
            json!({ "edge_collection": "knows", "edge_collections": null, "max_depth": 1 }),
            vec!["ab", "ac"],
        ),
    ] {
        assert_eq!(paths(&state, options.clone()).await, expected, "{options}");
    }
}

#[tokio::test]
async fn each_vertex_is_returned_once_by_its_best_path() {
    let state = state().await;
    let both = json!(["knows", { "edge_collection": "works_at", "direction": "any" }]);
    for (options, expected) in [
        // `d` by `c`, whose edges are the surer ones.
        (
            json!({ "edge_collections": both, "unique_vertices": "global" }),
            vec!["ab", "abx", "abxe", "ac", "acd"],
        ),
        (
            json!({ "edge_collection": "knows", "unique_vertices": "global", "min_depth": 2 }),
            vec!["acd"],
        ),
        (
            json!({ "edge_collection": "knows", "unique_vertices": "path", "min_depth": 2 }),
            vec!["abd", "acd"],
        ),
    ] {
        assert_eq!(paths(&state, options.clone()).await, expected, "{options}");
    }
}

#[tokio::test]
async fn what_the_route_cannot_follow_is_refused_and_says_why() {
    let state = state().await;
    for (options, status, expected) in [
        (
            json!({ "edge_collection": "knows", "edge_collections": ["works_at"] }),
            StatusCode::BAD_REQUEST,
            "cannot both be given",
        ),
        (
            json!({ "edge_collections": [] }),
            StatusCode::BAD_REQUEST,
            "needs an edge collection",
        ),
        (
            json!({ "edge_collections": ["knows", "knows"] }),
            StatusCode::BAD_REQUEST,
            "`knows` is listed more than once",
        ),
        (
            json!({ "edge_collections": ["knows", "_users"] }),
            StatusCode::FORBIDDEN,
            "_users",
        ),
        (
            json!({ "edge_collections": "knows" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "edge_collections",
        ),
        (
            json!({ "edge_collections": [{ "collection": "knows" }] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "expected the name of an edge collection",
        ),
        (
            json!({ "edge_collections": ["knows", "absent"] }),
            StatusCode::NOT_FOUND,
            "absent",
        ),
        (
            json!({ "edge_collection": "knows", "min_depth": 3, "max_depth": 2 }),
            StatusCode::BAD_REQUEST,
            "so there is no path",
        ),
        // The shortest path has one step unless the caller says otherwise.
        (
            json!({ "edge_collection": "knows", "max_depth": 0 }),
            StatusCode::BAD_REQUEST,
            "`min_depth` is 1 and `max_depth` is 0",
        ),
        // Without either it follows the default one, which is not there.
        (json!({}), StatusCode::NOT_FOUND, "document_relations"),
        (
            json!({ "unique_vertices": "all" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "unique_vertices",
        ),
    ] {
        let mut body = json!({ "start_vertex": "v/a" });
        body.as_object_mut()
            .unwrap()
            .extend(options.as_object().unwrap().clone());
        let (answered, text) = post(&state, &body).await;
        assert_eq!(answered, status, "{options}: {text}");
        assert!(text.contains(expected), "{options}: {text}");
        if status == StatusCode::BAD_REQUEST {
            assert!(text.contains("validation_error"), "{text}");
        }
    }
}
