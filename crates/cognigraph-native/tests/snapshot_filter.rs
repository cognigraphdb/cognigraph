//! A filtered export is the full export without the documents the filter
//! refuses, in every storage mode: only the filter's collections are
//! decided, their entries (type, indexes) stay, and other collections are
//! untouched.

use cognigraph_core::snapshot::DocumentFilter;
use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn fill(backend: &NativeBackend) {
    backend
        .ensure_collection("_users", CollectionType::Document)
        .await
        .unwrap();
    for (key, role) in [("a", "admin"), ("h", "host-admin"), ("v", "viewer")] {
        backend
            .create_document("_users", json!({"_key": key, "role": role}))
            .await
            .unwrap();
    }
    backend
        .ensure_collection("_tenants", CollectionType::Document)
        .await
        .unwrap();
    backend
        .create_document("_tenants", json!({"_key": "t"}))
        .await
        .unwrap();
    for i in 0..2_000 {
        backend
            .create_document(
                "notes",
                json!({"_key": format!("n{i}"), "role": "host-admin"}),
            )
            .await
            .unwrap();
    }
}

async fn check(backend: &NativeBackend, mode: &str) {
    fill(backend).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let filter = DocumentFilter::new(["_users", "_tenants"], move |collection, _, document| {
        counted.fetch_add(1, Ordering::SeqCst);
        collection == "_users" && document["role"] != "host-admin"
    });
    let mut text = Vec::new();
    for chunk in backend
        .export_snapshot_chunks_where(filter.clone())
        .await
        .unwrap()
    {
        text.extend_from_slice(&chunk.unwrap());
    }
    let filtered: Value = serde_json::from_slice(&text).unwrap();
    let mut expected = backend.export_snapshot().await.unwrap();
    filter.retain(&mut expected);
    assert_eq!(filtered, expected, "{mode}");
    let users = filtered["collections"]["_users"]["documents"]
        .as_object()
        .unwrap();
    assert_eq!(users.keys().collect::<Vec<_>>(), ["a", "v"], "{mode}");
    assert_eq!(
        filtered["collections"]["_tenants"]["documents"],
        json!({}),
        "{mode}"
    );
    assert_eq!(
        filtered["collections"]["notes"]["documents"]
            .as_object()
            .unwrap()
            .len(),
        2_000,
        "{mode}"
    );
    assert!(
        calls.load(Ordering::SeqCst) <= 8,
        "{mode}: the filter decided documents of other collections"
    );
}

#[tokio::test]
async fn a_filtered_export_matches_the_filtered_snapshot_in_every_mode() {
    check(&NativeBackend::new(), "memory").await;
    let dir = TempDir(std::env::temp_dir().join(format!("cg-filter-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&dir.0).unwrap();
    check(
        &NativeBackend::open(dir.0.join("e.redb")).unwrap(),
        "resident-embedded",
    )
    .await;
    check(
        &NativeBackend::open_with_modes(
            dir.0.join("s.redb"),
            VectorMode::Sidecar,
            StorageMode::Resident,
            0,
        )
        .unwrap(),
        "resident-sidecar",
    )
    .await;
    check(
        &NativeBackend::open_with_modes(
            dir.0.join("p.redb"),
            VectorMode::Sidecar,
            StorageMode::Paged,
            1024,
        )
        .unwrap(),
        "paged-sidecar",
    )
    .await;
}
