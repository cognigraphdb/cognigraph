//! Paging of `GET /api/documents`: an omitted limit is one default page, not
//! the whole collection; a zero or over-maximum limit is refused; every
//! response says where the next page starts, or that there is none.

use super::*;
use cognigraph_core::{BatchOp, CogniGraphError};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

async fn state_with(documents: usize) -> AppState {
    let state = AppState::new(NativeBackend::new());
    let ops = (0..documents)
        .map(|i| BatchOp::Insert {
            collection: "notes".into(),
            doc: json!({"_key": format!("k{i:05}")}),
        })
        .collect();
    state.backend.execute_batch(ops).await.unwrap();
    state
}

async fn list(
    state: &AppState,
    limit: Option<usize>,
    offset: Option<usize>,
) -> Result<Value, AppError> {
    list_documents(
        State(state.clone()),
        Query(ListQuery {
            collection: "notes".into(),
            limit,
            offset,
        }),
    )
    .await
    .map(|Json(body)| body)
}

fn refused(error: AppError) -> String {
    match error.0 {
        CogniGraphError::ValidationError(message) => message,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

#[tokio::test]
async fn an_omitted_limit_returns_one_default_page_and_where_the_next_starts() {
    let state = state_with(DEFAULT_LIST_LIMIT + 5).await;
    let body = list(&state, None, None).await.unwrap();
    assert_eq!(
        body["results"].as_array().unwrap().len(),
        DEFAULT_LIST_LIMIT
    );
    assert_eq!(body["count"], DEFAULT_LIST_LIMIT);
    assert_eq!(body["next_offset"], DEFAULT_LIST_LIMIT);
}

#[tokio::test]
async fn the_last_page_has_no_next_offset() {
    let state = state_with(DEFAULT_LIST_LIMIT + 5).await;
    let body = list(&state, None, Some(DEFAULT_LIST_LIMIT)).await.unwrap();
    assert_eq!(body["count"], 5);
    assert_eq!(body["next_offset"], Value::Null);
}

#[tokio::test]
async fn a_page_that_ends_exactly_at_the_last_document_has_no_next_offset() {
    let state = state_with(20).await;
    let body = list(&state, Some(10), Some(10)).await.unwrap();
    assert_eq!(body["count"], 10);
    assert_eq!(body["next_offset"], Value::Null);
    let first = list(&state, Some(10), None).await.unwrap();
    assert_eq!(first["next_offset"], 10);
}

#[tokio::test]
async fn an_offset_past_the_end_is_an_empty_last_page() {
    let state = state_with(3).await;
    for offset in [3, 50, usize::MAX] {
        let body = list(&state, Some(10), Some(offset)).await.unwrap();
        assert_eq!(body["count"], 0, "offset {offset}");
        assert_eq!(body["next_offset"], Value::Null, "offset {offset}");
    }
}

#[tokio::test]
async fn a_zero_limit_is_refused() {
    let state = state_with(3).await;
    let message = refused(list(&state, Some(0), None).await.unwrap_err());
    assert!(message.contains("limit"), "{message}");
    assert!(message.contains(&MAX_LIST_LIMIT.to_string()), "{message}");
}

#[tokio::test]
async fn a_limit_above_the_maximum_is_refused_and_the_maximum_is_served() {
    let state = state_with(MAX_LIST_LIMIT + 1).await;
    let message = refused(
        list(&state, Some(MAX_LIST_LIMIT + 1), None)
            .await
            .unwrap_err(),
    );
    assert!(message.contains(&MAX_LIST_LIMIT.to_string()), "{message}");
    refused(list(&state, Some(usize::MAX), None).await.unwrap_err());
    let body = list(&state, Some(MAX_LIST_LIMIT), None).await.unwrap();
    assert_eq!(body["count"], MAX_LIST_LIMIT);
    assert_eq!(body["next_offset"], MAX_LIST_LIMIT);
}

#[tokio::test]
async fn the_pages_cover_the_collection_once_in_order() {
    let state = state_with(25).await;
    let mut keys = Vec::new();
    let mut offset = Some(0);
    while let Some(start) = offset {
        let body = list(&state, Some(7), Some(start)).await.unwrap();
        for row in body["results"].as_array().unwrap() {
            keys.push(row["_key"].as_str().unwrap().to_string());
        }
        offset = body["next_offset"].as_u64().map(|next| next as usize);
    }
    let expected: Vec<String> = (0..25).map(|i| format!("k{i:05}")).collect();
    assert_eq!(keys, expected);
}
