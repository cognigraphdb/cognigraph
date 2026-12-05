//! A store opened with an explicit page-cache budget (the per-tenant share of
//! a process-wide budget) reads and writes like one opened with the default,
//! in both storage modes, across a close and a reopen.

use cognigraph_core::GraphBackend;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

#[tokio::test]
async fn a_small_page_cache_keeps_every_document_across_a_reopen() {
    for (storage, vector) in [
        (StorageMode::Resident, VectorMode::Embedded),
        (StorageMode::Paged, VectorMode::Sidecar),
    ] {
        let dir =
            std::env::temp_dir().join(format!("cognigraph-page-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("budget.redb");
        let open = || {
            NativeBackend::open_with_budget(&path, vector, storage, 64 * 1024, 64 * 1024).unwrap()
        };
        let backend = open();
        for i in 0..300 {
            backend
                .create_document(
                    "notes",
                    json!({"_key": format!("n{i:03}"), "text": "x".repeat(900)}),
                )
                .await
                .unwrap();
        }
        drop(backend);
        let reopened = open();
        assert_eq!(
            reopened
                .list_documents("notes", None, None)
                .await
                .unwrap()
                .len(),
            300,
            "{storage:?}"
        );
        assert_eq!(
            reopened
                .get_document("notes", "n299")
                .await
                .unwrap()
                .unwrap()["text"]
                .as_str()
                .unwrap()
                .len(),
            900
        );
        drop(reopened);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
