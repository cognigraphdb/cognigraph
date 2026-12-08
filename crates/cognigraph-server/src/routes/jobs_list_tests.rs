//! The job list pages by cursor only; the retired offset path is refused
//! with a pointer to the cursor.

use super::*;
use cognigraph_native::NativeBackend;

fn query(offset: Option<usize>) -> ListQuery {
    ListQuery {
        kind: None,
        status: None,
        limit: None,
        cursor: None,
        archived: ArchiveFilter::default(),
        offset,
    }
}

#[tokio::test]
async fn an_offset_listing_is_refused_with_the_cursor_named() {
    let state = AppState::new(NativeBackend::new());
    let error = list(State(state.clone()), Query(query(Some(10))))
        .await
        .expect_err("offset pagination is retired");
    let message = error.0.to_string();
    assert!(message.contains("offset"), "{message}");
    assert!(message.contains("next_cursor"), "{message}");
    let error = list(State(state.clone()), Query(query(Some(0))))
        .await
        .expect_err("even offset 0 is refused");
    assert!(error.0.to_string().contains("next_cursor"));
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_plain_listing_pages_by_cursor() {
    let state = AppState::new(NativeBackend::new());
    let Json(page) = list(State(state.clone()), Query(query(None)))
        .await
        .unwrap();
    assert_eq!(page["pagination"], "cursor");
    assert!(page.get("offset").is_none());
    state.jobs.shutdown().await;
}
