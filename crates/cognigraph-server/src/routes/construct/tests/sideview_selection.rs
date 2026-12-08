//! Selecting side views for the gap detector reads the selection, not every
//! side view in the tenant.

use super::*;
use crate::system_collections::SIDE_VIEWS_COLLECTION;
use crate::test_counting::CountingBackend;
use cognigraph_core::{BatchOp, CollectionType};

/// `views` side views per parent, for `parents` parents under `collection`.
async fn add_views(backend: &CountingBackend, collection: &str, parents: usize, views: usize) {
    backend
        .inner
        .ensure_collection(SIDE_VIEWS_COLLECTION, CollectionType::Document)
        .await
        .unwrap();
    let ops = (0..parents)
        .flat_map(|parent| {
            (0..views).map(move |view| BatchOp::Insert {
                collection: SIDE_VIEWS_COLLECTION.into(),
                doc: json!({
                    "_key": format!("{collection}-{parent}-{view}"),
                    "document_id": format!("{collection}/d{parent}"),
                    "question": "Who hosts DataCloud?",
                    "answer": "Nimbus.",
                }),
            })
        })
        .collect();
    backend.inner.execute_batch(ops).await.unwrap();
}

fn selection(body: Value) -> SideViewSelection {
    serde_json::from_value(body).unwrap()
}

#[tokio::test]
async fn named_documents_are_looked_up_by_parent() {
    let backend = CountingBackend::default();
    add_views(&backend, "tickets", 500, 4).await;
    add_views(&backend, "notes", 3, 2).await;
    backend.reset();
    let views = selected_side_views(
        &backend,
        &selection(json!({"collection": "notes", "documents": ["d0", "d2", "absent"]})),
    )
    .await
    .unwrap();
    let ids: Vec<_> = views.iter().map(|view| view.id.as_str()).collect();
    assert_eq!(ids, ["notes-0-0", "notes-0-1", "notes-2-0", "notes-2-1"]);
    assert_eq!(backend.scans(SIDE_VIEWS_COLLECTION), 0);
    assert_eq!(backend.reads(SIDE_VIEWS_COLLECTION).documents, 4);
}

#[tokio::test]
async fn a_whole_collection_over_the_limit_stops_reading_early() {
    let backend = CountingBackend::default();
    add_views(&backend, "notes", 4_000, 5).await;
    backend.reset();
    let Err(error) =
        selected_side_views(&backend, &selection(json!({"collection": "notes"}))).await
    else {
        panic!("20,000 side views exceed the limit");
    };
    assert!(
        error.0.to_string().contains("more than"),
        "unexpected error: {}",
        error.0
    );
    let read = backend.reads(SIDE_VIEWS_COLLECTION).documents;
    assert!(
        read <= MAX_SCANNED_SIDE_VIEWS + 1_024,
        "read {read} side views before refusing"
    );
    assert_eq!(backend.scans(SIDE_VIEWS_COLLECTION), 0);
}

#[tokio::test]
async fn a_whole_collection_selection_skips_other_collections() {
    let backend = CountingBackend::default();
    add_views(&backend, "notes", 2, 1).await;
    add_views(&backend, "notes2", 2, 1).await;
    add_views(&backend, "tickets", 2, 1).await;
    let views = selected_side_views(&backend, &selection(json!({"collection": "notes"})))
        .await
        .unwrap();
    let ids: Vec<_> = views.iter().map(|view| view.id.as_str()).collect();
    assert_eq!(ids, ["notes-0-0", "notes-1-0"]);
}
