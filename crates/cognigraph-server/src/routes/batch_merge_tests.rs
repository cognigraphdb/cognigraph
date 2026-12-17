//! `POST /api/batch` refuses a batch whose update carries anything but a
//! JSON object, and nothing of that batch is written.

use super::*;
use cognigraph_core::CogniGraphError;
use cognigraph_native::NativeBackend;
use serde_json::json;

#[tokio::test]
async fn a_scalar_null_or_array_update_refuses_the_whole_batch() {
    let state = AppState::new(NativeBackend::new());
    state
        .backend
        .create_document("notes", json!({"_key": "a", "n": 1}))
        .await
        .unwrap();
    let before = state.backend.get_document("notes", "a").await.unwrap();
    for bad in [
        json!(false),
        json!(7),
        json!("text"),
        json!(null),
        json!([1]),
    ] {
        let refused = execute_batch(
            State(state.clone()),
            Json(BatchRequest {
                ops: vec![
                    BatchOp::Insert {
                        collection: "notes".into(),
                        doc: json!({"_key": "b"}),
                    },
                    BatchOp::Update {
                        collection: "notes".into(),
                        key: "a".into(),
                        merge: bad.clone(),
                    },
                ],
                invalidate: vec![],
            }),
        )
        .await;
        assert!(
            matches!(refused, Err(AppError(CogniGraphError::ValidationError(_)))),
            "an update with {bad} was not refused"
        );
        assert!(
            state
                .backend
                .get_document("notes", "b")
                .await
                .unwrap()
                .is_none(),
            "the insert beside {bad} was written"
        );
        assert_eq!(
            state.backend.get_document("notes", "a").await.unwrap(),
            before,
            "{bad} changed the document"
        );
    }
}
