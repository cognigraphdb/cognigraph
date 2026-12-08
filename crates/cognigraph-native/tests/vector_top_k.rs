//! A `VECTOR_SEARCH` source reads the same nearest hits in the in-memory
//! engine and the native backend: LIMIT is the search's K only when nothing
//! between them can drop or reorder rows; otherwise K is 100, or the
//! LIMIT's offset + count when that is larger.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_and_execute_backend};
use serde_json::{Value, json};

const DOCS: usize = 150;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-vector-top-k-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Document `i` sits at angle `i / 100` from the query, so the nearest
/// order is the key order and no two scores tie.
fn docs() -> Vec<Value> {
    (0..DOCS)
        .map(|i| {
            let angle = i as f64 / 100.0;
            json!({
                "_key": format!("k{i:03}"),
                "_id": format!("docs/k{i:03}"),
                "odd": i % 2 == 1,
                "rank": DOCS - i,
                "embedding": [angle.cos(), angle.sin()],
            })
        })
        .collect()
}

fn keys(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .map(|row| row.as_str().unwrap().to_string())
        .collect()
}

/// `count` keys from `from` in steps of `step`.
fn expected(from: usize, step: usize, count: usize) -> Vec<String> {
    (0..count)
        .map(|n| format!("k{:03}", from + n * step))
        .collect()
}

#[tokio::test]
async fn both_engines_read_the_same_nearest_hits() {
    let dataset = InMemoryDataset::new().with_collection("docs", docs());
    let cases: [(&str, &str, Vec<String>); 5] = [
        (
            "no LIMIT: the default 100",
            "RETURN d._key",
            expected(0, 1, 100),
        ),
        (
            "LIMIT alone is K",
            "LIMIT 130 RETURN d._key",
            expected(0, 1, 130),
        ),
        (
            "a residual filter under the default",
            "FILTER d.odd LIMIT 10 RETURN d._key",
            expected(1, 2, 10),
        ),
        (
            "a residual filter with a LIMIT above the default",
            "FILTER d.odd LIMIT 120 RETURN d._key",
            expected(1, 2, 60),
        ),
        (
            "SORT reorders the 100 nearest",
            "SORT d.rank ASC LIMIT 3 RETURN d._key",
            vec!["k099".into(), "k098".into(), "k097".into()],
        ),
    ];
    for mode in ["memory", "paged-sidecar"] {
        let dir = TempDir::new();
        let backend = match mode {
            "memory" => NativeBackend::new(),
            _ => NativeBackend::open_with_modes(
                dir.0.join("store.redb"),
                VectorMode::Sidecar,
                StorageMode::Paged,
                4096,
            )
            .unwrap(),
        };
        backend
            .ensure_collection("docs", CollectionType::Document)
            .await
            .unwrap();
        for doc in docs() {
            backend.create_document("docs", doc).await.unwrap();
        }
        for (label, tail, want) in &cases {
            let query = format!("FOR d IN VECTOR_SEARCH(docs, [1.0, 0.0]) {tail}");
            let memory = parse_and_execute(&query, &dataset, &HashMap::new()).unwrap();
            let native = parse_and_execute_backend(&query, &backend, &HashMap::new())
                .await
                .unwrap();
            assert_eq!(&keys(&memory), want, "in-memory: {label}");
            assert_eq!(&keys(&native), want, "{mode}: {label}");
        }
    }
}

#[test]
fn explain_shows_the_k_of_the_search() {
    let dataset = InMemoryDataset::new().with_collection("docs", docs());
    let source = |tail: &str| {
        let rows = parse_and_execute(
            &format!("EXPLAIN FOR d IN VECTOR_SEARCH(docs, [1.0, 0.0]) {tail}"),
            &dataset,
            &HashMap::new(),
        )
        .unwrap();
        let source = &rows[0]["sources"][0];
        (source["limit_pushdown"].clone(), source["top_k"].clone())
    };
    assert_eq!(source("RETURN d"), (Value::Null, json!(100)));
    assert_eq!(source("LIMIT 2, 5 RETURN d"), (json!(7), json!(7)));
    assert_eq!(
        source("FILTER d.odd LIMIT 5 RETURN d"),
        (Value::Null, json!(100))
    );
    assert_eq!(
        source("FILTER d.odd LIMIT 500 RETURN d"),
        (Value::Null, json!(500))
    );
    assert_eq!(
        source("FILTER d.odd LIMIT @n RETURN d"),
        (Value::Null, json!("max(100, @n)"))
    );
    assert_eq!(source("LIMIT @n RETURN d"), (json!("@n"), json!("@n")));
    assert_eq!(
        source("FILTER d._score >= 0.5 AND d._score > 0.6 LIMIT 5 RETURN d"),
        (Value::Null, json!(100)),
        "a second threshold stays a residual filter"
    );
}
