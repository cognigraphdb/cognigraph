//! Arithmetic on stored integers stays exact across the signed and unsigned
//! 64-bit ranges in every storage mode: a stored value above `i64::MAX`
//! combines with another integer as an integer whenever the result fits
//! between -2^63 and 2^64 - 1, and the result is stored as one.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{QueryMode, parse_and_execute_backend_with_mode};
use serde_json::{Value, json};

const TWO_TO_63: u64 = 9_223_372_036_854_775_808;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-unsigned-arithmetic-{}",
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

fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    match mode {
        "memory" => NativeBackend::new(),
        "resident-embedded" => NativeBackend::open(&path).unwrap(),
        _ => NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
            .unwrap(),
    }
}

async fn run(backend: &NativeBackend, query: &str, binds: &HashMap<String, Value>) -> Vec<Value> {
    parse_and_execute_backend_with_mode(query, backend, binds, QueryMode::ReadWrite)
        .await
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

fn integers(values: &[Value]) -> bool {
    values.iter().all(|value| match value {
        Value::Array(items) => integers(items),
        other => other.is_i64() || other.is_u64(),
    })
}

#[tokio::test]
async fn stored_unsigned_integers_combine_exactly_in_every_mode() {
    for mode in ["memory", "resident-embedded", "paged-sidecar"] {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        backend
            .ensure_collection("ids", CollectionType::Document)
            .await
            .unwrap();
        let none = HashMap::new();
        run(
            &backend,
            r#"INSERT {_key: "a", big: 9223372036854775809, max: 18446744073709551615, min: 0 - 9223372036854775808} INTO ids"#,
            &none,
        )
        .await;

        let rows = run(
            &backend,
            "FOR d IN ids RETURN [d.big - 9223372036854775808, d.max - d.big, d.min + d.max, -d.min, d.max + 0 == d.max]",
            &none,
        )
        .await;
        assert_eq!(
            rows,
            [json!([
                1,
                9_223_372_036_854_775_806_u64,
                i64::MAX,
                TWO_TO_63,
                true
            ])],
            "{mode}"
        );

        let binds = HashMap::from([("big".to_string(), json!(TWO_TO_63))]);
        let rows = run(
            &backend,
            "FOR d IN ids RETURN [d.big - @big, @big - d.max, d.max / 5]",
            &binds,
        )
        .await;
        assert_eq!(
            rows,
            [json!([
                1,
                -9_223_372_036_854_775_807_i64,
                3_689_348_814_741_910_323_u64
            ])],
            "{mode}"
        );
        assert!(integers(&rows), "{mode}: {rows:?}");

        // A computed unsigned value is written as the integer it is.
        run(
            &backend,
            r#"FOR d IN ids UPDATE d._key WITH {next: d.big + 1, back: d.max - 1} IN ids"#,
            &none,
        )
        .await;
        let stored = backend.get_document("ids", "a").await.unwrap().unwrap();
        assert_eq!(stored["next"], json!(TWO_TO_63 + 2), "{mode}");
        assert_eq!(stored["back"], json!(u64::MAX - 1), "{mode}");
        assert!(
            stored["next"].is_u64() && stored["back"].is_u64(),
            "{mode}: {stored}"
        );
    }
}
