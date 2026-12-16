//! A record that import validation reads is named when it does not parse: as
//! the caller's document when the snapshot brings it, as a stored record when
//! the store holds it.

use cognigraph_native::NativeBackend;

use super::*;
use crate::state::AppState;

#[tokio::test]
async fn a_record_that_does_not_parse_is_named_by_where_it_came_from() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let manager = &state.promotions;
    let record = json!({"_key": "d", "schema_version": "Meridian pays 41 million"});
    let problem = "does not parse: invalid type: string, expected u32";

    let snapshot = json!({"collections": {
        DECISIONS_COLLECTION: {"type": "document", "documents": {"d": record}}
    }});
    let read = |snapshot: Value| async move {
        snapshot_or_stored::<PromotionDecision>(manager, &snapshot, DECISIONS_COLLECTION, "d").await
    };
    match read(snapshot).await.unwrap_err() {
        CogniGraphError::ValidationError(message) => assert_eq!(
            message,
            format!("snapshot document `{DECISIONS_COLLECTION}/d` {problem}")
        ),
        other => panic!("{other}"),
    }

    let nothing = json!({"collections": {}});
    manager
        .backend
        .ensure_collection(DECISIONS_COLLECTION, CollectionType::Document)
        .await
        .unwrap();
    assert!(read(nothing.clone()).await.unwrap().is_none());
    manager
        .backend
        .create_document(DECISIONS_COLLECTION, record)
        .await
        .unwrap();
    match read(nothing).await.unwrap_err() {
        CogniGraphError::UnreadableRecord(message) => assert_eq!(
            message,
            format!("stored record `{DECISIONS_COLLECTION}/d` {problem}")
        ),
        other => panic!("{other}"),
    }
}
