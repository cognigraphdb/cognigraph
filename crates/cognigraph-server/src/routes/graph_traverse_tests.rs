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

pub(super) async fn post(state: &AppState, body: &Value) -> (StatusCode, String) {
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
    let mut paths = paths_in_order(state, options).await;
    paths.sort();
    paths
}

/// The keys along each path, in the order of the answer.
async fn paths_in_order(state: &AppState, options: Value) -> Vec<String> {
    let mut body = json!({ "start_vertex": "v/a" });
    body.as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    let (status, text) = post(state, &body).await;
    assert_eq!(status, StatusCode::OK, "{options}: {text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    let results = answer["results"].as_array().unwrap();
    assert_eq!(answer["count"], json!(results.len()));
    results
        .iter()
        .map(|path| {
            let vertices = path["vertices"].as_array().unwrap();
            vertices
                .iter()
                .map(|v| v["_key"].as_str().unwrap())
                .collect()
        })
        .collect()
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

/// `v/n0` to `v/n12` in a line, and a shorter way from `n0` to `n3` that is
/// worth less. The edges have keys, since a traversal lists them by key.
pub(super) async fn line() -> AppState {
    let state = AppState::new(NativeBackend::new());
    for n in 0..=12 {
        let vertex = json!({ "_key": format!("n{n}") });
        state.backend.create_document("v", vertex).await.unwrap();
    }
    let steps = (0..12).map(|n| (n, n + 1, 1.0)).chain([(0, 3, 0.3)]);
    for (number, (from, to, confidence)) in steps.enumerate() {
        let edge = json!({
            "_key": format!("e{number:02}"), "_from": format!("v/n{from}"),
            "_to": format!("v/n{to}"), "confidence": confidence
        });
        state.backend.create_edge("next", edge).await.unwrap();
    }
    state
}

#[tokio::test]
async fn a_target_gives_the_best_paths_to_it() {
    let state = line().await;
    for (options, expected) in [
        // Further than a traversal without a target may look, without asking.
        (
            json!({ "target_vertex": "v/n12" }),
            vec!["n0n3n4n5n6n7n8n9n10n11n12"],
        ),
        (json!({ "target_vertex": "v/n3" }), vec!["n0n3"]),
        (
            json!({ "target_vertex": "v/n3", "prefer": "steps" }),
            vec!["n0n3"],
        ),
        // Three steps of 0.8 each are worth more than one of 0.3 x 0.8.
        (
            json!({ "target_vertex": "v/n3", "prefer": "score" }),
            vec!["n0n1n2n3"],
        ),
        (
            json!({ "target_vertex": "v/n3", "prefer": "score", "max_depth": 2 }),
            vec!["n0n3"],
        ),
        // Every step costs nothing or everything.
        (
            json!({ "target_vertex": "v/n12", "prefer": "score", "path_decay": 1 }),
            vec!["n0n1n2n3n4n5n6n7n8n9n10n11n12"],
        ),
        (
            json!({ "target_vertex": "v/n3", "min_confidence": 0.5 }),
            vec!["n0n1n2n3"],
        ),
        (json!({ "target_vertex": "v/n12", "max_depth": 9 }), vec![]),
        (
            json!({ "target_vertex": "v/n12", "direction": "inbound" }),
            vec![],
        ),
        // The start is a path of no steps, if it is asked for.
        (
            json!({ "target_vertex": "v/n0", "direction": "any" }),
            vec![],
        ),
        (
            json!({ "target_vertex": "v/n0", "min_depth": 0 }),
            vec!["n0"],
        ),
        (
            json!({ "target_vertex": "v/n0", "min_depth": 0, "max_depth": 0 }),
            vec!["n0"],
        ),
        (json!({ "target_vertex": "v/none" }), vec![]),
        // Several of them, the best first, and no more than there are.
        (json!({ "target_vertex": "v/n3", "k": 1 }), vec!["n0n3"]),
        (
            json!({ "target_vertex": "v/n3", "k": 100 }),
            vec!["n0n3", "n0n1n2n3"],
        ),
        (
            json!({ "target_vertex": "v/n3", "k": 2, "prefer": "score" }),
            vec!["n0n1n2n3", "n0n3"],
        ),
        (
            json!({ "target_vertex": "v/n3", "k": 2, "max_depth": 2 }),
            vec!["n0n3"],
        ),
        // Null is the same as leaving it out.
        (
            json!({ "target_vertex": "v/n3", "prefer": null, "k": null, "unique_vertices": null, "max_depth": null }),
            vec!["n0n3"],
        ),
        // Without a target the depth is 3 as before.
        (
            json!({ "target_vertex": null, "min_depth": 3 }),
            vec!["n0n1n2n3", "n0n3n4n5"],
        ),
    ] {
        let mut asked = json!({ "start_vertex": "v/n0", "edge_collection": "next" });
        asked
            .as_object_mut()
            .unwrap()
            .extend(options.as_object().unwrap().clone());
        assert_eq!(paths_in_order(&state, asked).await, expected, "{options}");
    }
}

#[tokio::test]
async fn a_target_that_does_not_fit_the_other_options_is_refused() {
    let state = line().await;
    for (options, status, expected) in [
        (
            json!({ "prefer": "score" }),
            StatusCode::BAD_REQUEST,
            "`prefer` needs a `target_vertex`",
        ),
        (
            json!({ "k": 2 }),
            StatusCode::BAD_REQUEST,
            "`k` needs a `target_vertex`",
        ),
        (
            json!({ "target_vertex": "v/n3", "k": 0 }),
            StatusCode::BAD_REQUEST,
            "`k` is 0; from 1 to 100 paths can be asked for",
        ),
        (
            json!({ "target_vertex": "v/n3", "k": 101 }),
            StatusCode::BAD_REQUEST,
            "`k` is 101; from 1 to 100 paths can be asked for",
        ),
        (
            json!({ "target_vertex": "v/n3", "k": 1.5 }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "k",
        ),
        (
            json!({ "target_vertex": "v/n3", "unique_vertices": "global" }),
            StatusCode::BAD_REQUEST,
            "`unique_vertices` does not go with a `target_vertex`",
        ),
        (
            json!({ "target_vertex": "v/n3", "max_depth": 101 }),
            StatusCode::BAD_REQUEST,
            "`max_depth` is 101; the maximum with a target is 100",
        ),
        (
            json!({ "target_vertex": "v/n3", "min_depth": 2 }),
            StatusCode::BAD_REQUEST,
            "with a target it is 0 or 1",
        ),
        (
            json!({ "target_vertex": "v/n3", "max_depth": 0 }),
            StatusCode::BAD_REQUEST,
            "`min_depth` is 1 and `max_depth` is 0",
        ),
        (
            json!({ "target_vertex": "v/n3", "prefer": "score", "path_decay": 1.5 }),
            StatusCode::BAD_REQUEST,
            "`path_decay` is 1.5",
        ),
        // Without a target the maximum is the one it was.
        (
            json!({ "max_depth": 11 }),
            StatusCode::BAD_REQUEST,
            "the maximum is 10",
        ),
        (
            json!({ "target_vertex": "v/n3", "prefer": "cheapest" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "prefer",
        ),
        (
            json!({ "target_vertex": { "_id": "v/n3" } }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "target_vertex",
        ),
        (
            json!({ "target_vertex": "_users/admin" }),
            StatusCode::FORBIDDEN,
            "_users",
        ),
        (
            json!({ "target_vertex": "v/n3", "edge_collection": "absent" }),
            StatusCode::NOT_FOUND,
            "absent",
        ),
    ] {
        let mut body = json!({ "start_vertex": "v/n0", "edge_collection": "next" });
        body.as_object_mut()
            .unwrap()
            .extend(options.as_object().unwrap().clone());
        let (answered, text) = post(&state, &body).await;
        assert_eq!(answered, status, "{options}: {text}");
        assert!(text.contains(expected), "{options}: {text}");
    }
}
