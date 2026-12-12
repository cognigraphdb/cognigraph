//! `RETURN DISTINCT` after a mutation deduplicates the projected results
//! the way a read does (CGQL equality, first occurrence kept in order and in
//! shape) while every row's write still happens.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{QueryMode, parse_and_execute_backend_with_mode};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-mutation-distinct-{}",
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

async fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    let backend = match mode {
        "memory" => NativeBackend::new(),
        "resident" => NativeBackend::open(&path).unwrap(),
        _ => NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
            .unwrap(),
    };
    backend
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    backend
}

async fn run(backend: &NativeBackend, query: &str) -> Vec<Value> {
    parse_and_execute_backend_with_mode(query, backend, &HashMap::new(), QueryMode::ReadWrite)
        .await
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

async fn keys(backend: &NativeBackend) -> Vec<Value> {
    run(backend, "FOR d IN c SORT d._key RETURN d._key").await
}

const MODES: [&str; 3] = ["memory", "resident", "paged"];

#[tokio::test]
async fn distinct_after_insert_keeps_one_result_and_every_write() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        assert_eq!(
            run(
                &backend,
                "FOR t IN [1, 2] INSERT {_key: TO_STRING(t)} INTO c RETURN DISTINCT 1"
            )
            .await,
            [json!(1)],
            "{mode}"
        );
        assert_eq!(keys(&backend).await, [json!("1"), json!("2")], "{mode}");
    }
}

#[tokio::test]
async fn distinct_after_a_mutation_matches_the_read_and_keeps_first_occurrences() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        // 2 and 2.0 are one value: the first, an integer, is kept.
        let projection = "t == 1 ? 2 : (t == 2 ? 2.0 : (t == 4 ? 1 : 3))";
        let written = run(
            &backend,
            &format!(
                "FOR t IN [1, 2, 3, 4, 5] INSERT {{_key: CONCAT(\"m\", t)}} INTO c RETURN DISTINCT {projection}"
            ),
        )
        .await;
        let read = run(
            &backend,
            &format!("FOR t IN [1, 2, 3, 4, 5] RETURN DISTINCT {projection}"),
        )
        .await;
        assert_eq!(written, [json!(2), json!(3), json!(1)], "{mode}");
        assert_eq!(written, read, "{mode}");
        assert!(written[0].is_i64(), "{mode}: {written:?}");
        assert_eq!(keys(&backend).await.len(), 5, "{mode}");

        // Order of first occurrence, with objects compared by value.
        let written = run(
            &backend,
            r#"FOR t IN [{n: 3, k: "a"}, {n: 1, k: "b"}, {n: 3, k: "c"}, {n: 2, k: "d"}, {n: 1, k: "e"}]
               INSERT {_key: CONCAT("o", t.k)} INTO c RETURN DISTINCT {n: t.n}"#,
        )
        .await;
        assert_eq!(
            written,
            [json!({"n": 3}), json!({"n": 1}), json!({"n": 2})],
            "{mode}"
        );
        assert_eq!(keys(&backend).await.len(), 10, "{mode}");
    }
}

#[tokio::test]
async fn distinct_applies_to_update_replace_upsert_and_remove() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        run(
            &backend,
            "FOR k IN [\"a\", \"b\", \"c\"] INSERT {_key: k, g: 1} INTO c",
        )
        .await;
        for (query, expected) in [
            (
                "FOR k IN [\"a\", \"b\", \"c\"] UPDATE k WITH {g: 2} IN c RETURN DISTINCT NEW.g",
                json!([2]),
            ),
            (
                "FOR k IN [\"a\", \"b\", \"c\"] REPLACE k WITH {h: 3} IN c RETURN DISTINCT [OLD.g, NEW.h]",
                json!([[2, 3]]),
            ),
            (
                "FOR k IN [\"a\", \"b\", \"z\"] UPSERT {_key: k} INSERT {_key: k, h: 4} UPDATE {h: 4} IN c RETURN DISTINCT NEW.h",
                json!([4]),
            ),
            (
                "FOR k IN [\"a\", \"b\", \"c\", \"z\"] REMOVE k IN c RETURN DISTINCT OLD.h > 3",
                json!([true, false]),
            ),
        ] {
            assert_eq!(
                Value::Array(run(&backend, query).await),
                expected,
                "{mode}: {query}"
            );
        }
        assert_eq!(
            keys(&backend).await,
            Vec::<Value>::new(),
            "{mode}: every row was written"
        );
    }
}

#[tokio::test]
async fn a_mutation_without_distinct_still_returns_every_row() {
    let dir = TempDir::new();
    let backend = open(&dir, "resident").await;
    assert_eq!(
        run(
            &backend,
            "FOR t IN [1, 2, 3] INSERT {_key: TO_STRING(t)} INTO c RETURN 1"
        )
        .await,
        [json!(1), json!(1), json!(1)]
    );
    assert_eq!(
        run(
            &backend,
            "INSERT {_key: \"x\"} INTO c RETURN DISTINCT NEW._key"
        )
        .await,
        [json!("x")]
    );
}
