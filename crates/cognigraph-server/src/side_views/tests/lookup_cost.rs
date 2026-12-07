//! Finding a parent's side views reads an index, not the whole collection.

use super::*;

const PARENTS: usize = 200;
const VIEWS_PER_PARENT: usize = 10;

/// `PARENTS` source documents with `VIEWS_PER_PARENT` side views each,
/// written straight to the store as an older version or an import left them:
/// no index on `document_id`.
async fn populated() -> FaultBackend {
    let backend = FaultBackend::new();
    let mut ops = Vec::new();
    for parent in 0..PARENTS {
        ops.push(BatchOp::Insert {
            collection: "notes".into(),
            doc: json!({"_key": format!("p{parent}"), "text": "Source"}),
        });
        for view in 0..VIEWS_PER_PARENT {
            ops.push(BatchOp::Insert {
                collection: SIDE_VIEWS_COLLECTION.into(),
                doc: json!({
                    "_key": format!("sv-{parent}-{view}"),
                    "document_id": format!("notes/p{parent}"),
                    "question": "Q",
                }),
            });
        }
    }
    for collection in ["notes", SIDE_VIEWS_COLLECTION] {
        backend
            .inner
            .ensure_collection(collection, CollectionType::Document)
            .await
            .unwrap();
    }
    backend.inner.execute_batch(ops).await.unwrap();
    backend
}

async fn views_of(backend: &FaultBackend, parent: usize) -> usize {
    backend
        .inner
        .list_documents(SIDE_VIEWS_COLLECTION, None, None)
        .await
        .unwrap()
        .iter()
        .filter(|row| row["document_id"] == json!(format!("notes/p{parent}")))
        .count()
}

#[tokio::test]
async fn deleting_a_parent_finds_its_side_views_without_scanning() {
    let backend = populated().await;
    let side_views = SideViews::default();
    for parent in 0..3 {
        let (deleted, removed) = side_views
            .delete_document(&backend, "notes", &format!("p{parent}"))
            .await
            .unwrap();
        assert!(deleted);
        assert_eq!(removed, VIEWS_PER_PARENT);
    }
    assert_eq!(
        backend.side_view_scans.load(Ordering::SeqCst),
        0,
        "a delete must look its side views up by parent"
    );
    assert_eq!(views_of(&backend, 0).await, 0);
    assert_eq!(views_of(&backend, 3).await, VIEWS_PER_PARENT);
}

#[tokio::test]
async fn a_batch_of_deletes_finds_every_parent_without_scanning() {
    let backend = populated().await;
    let ops = (0..50)
        .map(|parent| BatchOp::Delete {
            collection: "notes".into(),
            key: format!("p{parent}"),
        })
        .collect();
    let results = SideViews::default()
        .execute_batch(&backend, ops)
        .await
        .unwrap();
    assert_eq!(results.len(), 50, "only the caller's results come back");
    assert_eq!(backend.side_view_scans.load(Ordering::SeqCst), 0);
    for parent in [0, 49] {
        assert_eq!(views_of(&backend, parent).await, 0);
    }
    assert_eq!(views_of(&backend, 50).await, VIEWS_PER_PARENT);
}

#[tokio::test]
async fn generating_side_views_declares_the_parent_index() {
    let state = AppState::new(NativeBackend::new());
    seed(&state, "notes", "a", 0).await;
    let source = prepare(&state, false).await;
    state
        .side_views
        .publish(
            state.managed_backend.as_ref(),
            source,
            surfaces("New"),
            false,
        )
        .await
        .unwrap();
    let indexes = state
        .managed_backend
        .list_indexes(SIDE_VIEWS_COLLECTION)
        .await
        .unwrap();
    assert!(
        indexes
            .iter()
            .any(|index| index.fields == ["document_id"] && !index.unique),
        "side views carry a non-unique index on document_id: {indexes:?}"
    );
}
