//! The counters of filtered vector searches. They are the process's own, so
//! this file has one test.

use cognigraph_core::{
    CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
    VectorSearchOpts,
};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode, metrics_text};
use serde_json::json;
use std::path::PathBuf;

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn counts() -> [u64; 2] {
    let text = metrics_text();
    ["walks", "reuses"].map(|what| {
        let name = format!("cognigraph_vector_filter_{what}_total");
        assert!(text.contains(&format!("# TYPE {name} counter\n")), "{text}");
        let value = text
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{name} ")));
        value.unwrap().parse().unwrap()
    })
}

#[tokio::test]
async fn each_walk_and_each_search_that_needed_none_counts_once() {
    let dir = std::env::temp_dir().join(format!("cg-filter-metrics-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = TempDir(dir);
    let path = dir.0.join("data.redb");
    let backend =
        NativeBackend::open_with_modes(path, VectorMode::Sidecar, StorageMode::Paged, 0).unwrap();
    let kind = CollectionType::Document;
    backend.ensure_collection("docs", kind).await.unwrap();
    let row =
        |i: usize| json!({"_key": format!("d{i:02}"), "n": i, "all": 1, "embedding": [1.0, i]});
    backend
        .bulk_insert("docs", (0..90).map(row).collect())
        .unwrap();
    let search = async |filter: &[(&str, i64)], limit: usize| {
        let opts = VectorSearchOpts {
            threshold: None,
            limit,
            model_name: None,
            filter: filter
                .iter()
                .map(|(name, value)| FieldPredicate {
                    path: vec![name.to_string()],
                    op: PredicateOp::Eq,
                    value: json!(value),
                })
                .collect(),
        };
        let hits = backend.vector_search("docs", &[1.0, 0.0], &opts).await;
        hits.unwrap().len()
    };
    assert_eq!(counts(), [0, 0]);
    assert_eq!(search(&[], 3).await, 3);
    assert_eq!(counts(), [0, 0], "no filter");
    assert_eq!(search(&[("n", 7)], 3).await, 1);
    assert_eq!(counts(), [1, 0], "a walk");
    assert_eq!(search(&[("n", 7)], 3).await, 1);
    assert_eq!(counts(), [1, 1], "the same filter");
    let written = json!({"seen": true});
    backend
        .update_document("docs", "d07", written)
        .await
        .unwrap();
    assert_eq!(search(&[("n", 7)], 3).await, 1);
    assert_eq!(counts(), [1, 2], "the same filter after a write");
    assert_eq!(search(&[("n", 8)], 3).await, 1);
    assert_eq!(counts(), [2, 2], "another filter");
    let index = IndexDef {
        fields: vec!["n".into()],
        unique: false,
        sparse: false,
        index_type: IndexType::Persistent,
        name: None,
    };
    backend.ensure_index("docs", &index).await.unwrap();
    assert_eq!(search(&[("n", 9)], 3).await, 1);
    assert_eq!(counts(), [2, 2], "an index");
}
