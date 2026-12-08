//! The relationships route answers one page of a vertex's edges: a default
//! and a maximum `limit`, a key cursor, and whether more edges remain.

use super::*;
use crate::error::AppError;
use cognigraph_core::CogniGraphError;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

const HUB: &str = "v/hub";

fn query(
    direction: Direction,
    limit: Option<usize>,
    after_key: Option<&str>,
) -> RelationshipsQuery {
    RelationshipsQuery {
        collection: "links".into(),
        vertex_id: HUB.into(),
        direction,
        limit: limit.unwrap_or_else(default_relationships_limit),
        after_key: after_key.map(str::to_string),
    }
}

async fn page(state: &AppState, q: RelationshipsQuery) -> Value {
    let Json(body) = get_relationships(State(state.clone()), Query(q))
        .await
        .unwrap();
    body
}

fn keys(body: &Value) -> Vec<String> {
    body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| edge["_key"].as_str().unwrap().to_string())
        .collect()
}

fn validation(error: AppError) -> String {
    match error.0 {
        CogniGraphError::ValidationError(message) => message,
        other => panic!("expected a validation error, got {other}"),
    }
}

/// A hub with `n` outbound edges (`o0000`…) and `n` inbound edges
/// (`i0000`…), and one unrelated edge.
async fn hub(n: usize) -> AppState {
    let state = AppState::new(NativeBackend::new());
    for i in 0..n {
        for (key, from, to) in [
            (format!("o{i:04}"), HUB.to_string(), format!("v/t{i}")),
            (format!("i{i:04}"), format!("v/s{i}"), HUB.to_string()),
        ] {
            state
                .backend
                .create_edge("links", json!({"_key": key, "_from": from, "_to": to}))
                .await
                .unwrap();
        }
    }
    state
        .backend
        .create_edge("links", json!({"_key": "zz", "_from": "v/a", "_to": "v/b"}))
        .await
        .unwrap();
    state
}

/// Past the maximum page in every direction: the default page, the largest
/// page, and the cursor walk that returns every edge exactly once.
#[tokio::test]
async fn a_vertex_with_more_edges_than_the_cap_is_answered_page_by_page() {
    let n = MAX_RELATIONSHIPS_LIMIT + 5;
    let state = hub(n).await;
    for (direction, total) in [
        (Direction::Outbound, n),
        (Direction::Inbound, n),
        (Direction::Any, 2 * n),
    ] {
        // The documented default page is 100 edges.
        let first = page(&state, query(direction, None, None)).await;
        assert_eq!(first["count"], json!(100), "{direction:?}");
        assert_eq!(first["limit"], json!(100));
        assert_eq!(first["has_more"], json!(true));
        let first_keys = keys(&first);
        assert_eq!(first["next_after_key"], json!(first_keys.last().unwrap()));

        let largest = page(
            &state,
            query(direction, Some(MAX_RELATIONSHIPS_LIMIT), None),
        )
        .await;
        assert_eq!(
            largest["count"],
            json!(MAX_RELATIONSHIPS_LIMIT),
            "{direction:?}"
        );
        assert_eq!(largest["has_more"], json!(true));
        assert_eq!(
            keys(&largest)[..DEFAULT_RELATIONSHIPS_LIMIT],
            first_keys[..]
        );

        let mut seen = Vec::new();
        let mut after: Option<String> = None;
        let mut pages = 0;
        loop {
            let body = page(
                &state,
                query(direction, Some(MAX_RELATIONSHIPS_LIMIT), after.as_deref()),
            )
            .await;
            pages += 1;
            // A cursor the route ignores would serve the first page forever.
            assert!(
                pages <= total.div_ceil(MAX_RELATIONSHIPS_LIMIT),
                "{direction:?}: more pages than edges"
            );
            seen.extend(keys(&body));
            if body["has_more"] == json!(false) {
                assert_eq!(body["next_after_key"], Value::Null);
                break;
            }
            after = Some(body["next_after_key"].as_str().unwrap().to_string());
        }
        assert_eq!(seen.len(), total, "{direction:?}");
        let mut sorted = seen.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, seen, "{direction:?}: key order, each edge once");
        assert!(!seen.contains(&"zz".to_string()));
        assert_eq!(
            pages,
            total.div_ceil(MAX_RELATIONSHIPS_LIMIT),
            "{direction:?}"
        );
    }
}

/// A page that holds every remaining edge says so, and so does a vertex
/// with fewer edges than the default.
#[tokio::test]
async fn the_last_page_has_no_cursor() {
    let state = hub(3).await;
    let body = page(&state, query(Direction::Outbound, None, None)).await;
    assert_eq!(keys(&body), ["o0000", "o0001", "o0002"]);
    assert_eq!(body["has_more"], json!(false));
    assert_eq!(body["next_after_key"], Value::Null);

    let body = page(&state, query(Direction::Outbound, Some(2), None)).await;
    assert_eq!(keys(&body), ["o0000", "o0001"]);
    assert_eq!(body["next_after_key"], json!("o0001"));
    let body = page(&state, query(Direction::Outbound, Some(2), Some("o0001"))).await;
    assert_eq!(keys(&body), ["o0002"]);
    assert_eq!(body["has_more"], json!(false));
    // Exactly the remaining edges: nothing more.
    let body = page(&state, query(Direction::Outbound, Some(1), Some("o0001"))).await;
    assert_eq!(keys(&body), ["o0002"]);
    assert_eq!(body["has_more"], json!(false));
}

#[tokio::test]
async fn a_limit_above_the_maximum_or_of_zero_is_refused() {
    let state = hub(1).await;
    for limit in [MAX_RELATIONSHIPS_LIMIT + 1, u32::MAX as usize, usize::MAX] {
        let message = validation(
            get_relationships(
                State(state.clone()),
                Query(query(Direction::Any, Some(limit), None)),
            )
            .await
            .unwrap_err(),
        );
        assert!(message.contains("`limit`"), "{message}");
        assert!(message.contains("the maximum is 1000"), "{message}");
    }
    let message = validation(
        get_relationships(
            State(state.clone()),
            Query(query(Direction::Any, Some(0), None)),
        )
        .await
        .unwrap_err(),
    );
    assert!(message.contains("`limit` must be at least 1"), "{message}");
}

/// The query string carries the parameters; without them the defaults apply.
#[test]
fn the_query_string_parses_limit_and_cursor_with_defaults() {
    let parse = |text: &str| {
        let uri: axum::http::Uri = format!("/api/graph/relationships?{text}").parse().unwrap();
        Query::<RelationshipsQuery>::try_from_uri(&uri).map(|Query(q)| q)
    };
    let q = parse("vertex_id=v%2Fhub").unwrap();
    assert_eq!(q.limit, DEFAULT_RELATIONSHIPS_LIMIT);
    assert_eq!(q.after_key, None);
    let q = parse("vertex_id=v%2Fhub&limit=7&after_key=o0003").unwrap();
    assert_eq!(q.limit, 7);
    assert_eq!(q.after_key.as_deref(), Some("o0003"));
    assert!(parse("vertex_id=v&limit=-1").is_err());
    assert!(parse("vertex_id=v&limit=ten").is_err());
}
