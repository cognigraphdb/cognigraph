//! The operation cap of `POST /api/batch`: a batch of at most
//! `MAX_BATCH_OPS` operations runs, a larger one is refused whole before
//! anything is planned or written.

use super::*;
use cognigraph_core::{CogniGraphError, MAX_BATCH_OPS};
use cognigraph_native::NativeBackend;
use serde_json::json;

fn inserts(count: usize) -> Vec<BatchOp> {
    (0..count)
        .map(|i| BatchOp::Insert {
            collection: "notes".into(),
            doc: json!({"_key": format!("k{i:05}")}),
        })
        .collect()
}

async fn run(state: &AppState, ops: Vec<BatchOp>) -> Result<serde_json::Value, AppError> {
    execute_batch(
        State(state.clone()),
        Json(BatchRequest {
            ops,
            invalidate: vec![],
        }),
    )
    .await
    .map(|Json(body)| body)
}

#[tokio::test]
async fn a_batch_at_the_cap_runs() {
    let state = AppState::new(NativeBackend::new());
    let body = run(&state, inserts(MAX_BATCH_OPS)).await.unwrap();
    assert_eq!(body["count"], MAX_BATCH_OPS);
}

#[tokio::test]
async fn a_batch_over_the_cap_is_refused_and_writes_nothing() {
    let state = AppState::new(NativeBackend::new());
    let error = run(&state, inserts(MAX_BATCH_OPS + 1)).await.unwrap_err();
    match error.0 {
        CogniGraphError::ValidationError(message) => {
            assert!(message.contains(&MAX_BATCH_OPS.to_string()), "{message}");
        }
        other => panic!("expected a validation error, got {other:?}"),
    }
    assert!(
        state
            .backend
            .get_document("notes", "k00000")
            .await
            .unwrap_or(None)
            .is_none()
    );
}

#[tokio::test]
async fn an_empty_batch_still_answers_an_empty_result() {
    let state = AppState::new(NativeBackend::new());
    let body = run(&state, Vec::new()).await.unwrap();
    assert_eq!(body["count"], 0);
}
