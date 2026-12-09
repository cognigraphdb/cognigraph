//! A text search reports, with its hits, the share of the query's term weight
//! the searched fields' vocabulary knows, in every storage mode, from the
//! same index the hits came from.

use std::path::PathBuf;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("cognigraph-text-coverage-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MODES: [&str; 3] = ["memory", "resident-embedded", "paged-sidecar"];

fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    match mode {
        "memory" => NativeBackend::new(),
        "resident-embedded" => NativeBackend::open(&path).unwrap(),
        "paged-sidecar" => {
            NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
                .unwrap()
        }
        other => panic!("{other}"),
    }
}

fn fields() -> Vec<String> {
    vec!["title".into(), "content".into()]
}

async fn seeded(dir: &TempDir, mode: &str) -> NativeBackend {
    let backend = open(dir, mode);
    for (key, title, content) in [
        ("a", "Aspirin", "pain relief and fever"),
        ("b", "Ibuprofen", "pain and swelling"),
    ] {
        backend
            .create_document(
                "labels",
                json!({"_key": key, "title": title, "content": content}),
            )
            .await
            .unwrap();
    }
    backend
}

#[tokio::test]
async fn known_terms_report_full_coverage_with_the_hits() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = seeded(&dir, mode).await;
        let result = backend
            .text_search_with_coverage("labels", "aspirin pain", &fields(), 10)
            .await
            .unwrap();
        assert_eq!(result.term_coverage, Some(1.0), "{mode}");
        let plain = backend
            .text_search("labels", "aspirin pain", &fields(), 10)
            .await
            .unwrap();
        let ids = |hits: &[cognigraph_core::SearchHit]| -> Vec<String> {
            hits.iter()
                .map(|hit| hit.document["_id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(ids(&result.hits), ids(&plain), "{mode}");
        assert_eq!(ids(&result.hits)[0], "labels/a", "{mode}");
    }
}

#[tokio::test]
async fn unknown_terms_report_no_coverage_and_no_hits() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = seeded(&dir, mode).await;
        let result = backend
            .text_search_with_coverage("labels", "dor de cabeça", &fields(), 10)
            .await
            .unwrap();
        assert!(result.hits.is_empty(), "{mode}");
        assert_eq!(result.term_coverage, Some(0.0), "{mode}");
    }
}

#[tokio::test]
async fn partly_known_queries_report_a_share() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = seeded(&dir, mode).await;
        let result = backend
            .text_search_with_coverage("labels", "aspirina para a pain", &fields(), 10)
            .await
            .unwrap();
        let coverage = result.term_coverage.unwrap();
        assert!(coverage > 0.0 && coverage < 0.5, "{mode}: {coverage}");
        assert!(!result.hits.is_empty(), "{mode}");
    }
}

/// An empty collection has no vocabulary: no hits, no coverage.
#[tokio::test]
async fn an_empty_collection_reports_no_coverage() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        backend
            .ensure_collection("labels", CollectionType::Document)
            .await
            .unwrap();
        let result = backend
            .text_search_with_coverage("labels", "aspirin", &fields(), 10)
            .await
            .unwrap();
        assert!(result.hits.is_empty(), "{mode}");
        assert_eq!(result.term_coverage, Some(0.0), "{mode}");
    }
}

/// The coverage follows writes: a word added to the collection is known to
/// the next search.
#[tokio::test]
async fn coverage_follows_writes() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = seeded(&dir, mode).await;
        let before = backend
            .text_search_with_coverage("labels", "paracetamol", &fields(), 10)
            .await
            .unwrap();
        assert_eq!(before.term_coverage, Some(0.0), "{mode}");
        backend
            .create_document(
                "labels",
                json!({"_key": "c", "title": "Paracetamol", "content": "fever"}),
            )
            .await
            .unwrap();
        let after = backend
            .text_search_with_coverage("labels", "paracetamol", &fields(), 10)
            .await
            .unwrap();
        assert_eq!(after.term_coverage, Some(1.0), "{mode}");
        assert_eq!(after.hits.len(), 1, "{mode}");
    }
}
