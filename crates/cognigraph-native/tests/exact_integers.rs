//! CGQL keeps integers above 2^53 apart in every storage mode, with and
//! without an index on the compared field: equality, membership, UPSERT's
//! match and grouping all compare exact values, and an integer literal is
//! stored as an integer.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{QueryMode, parse_and_execute_backend_with_mode};
use serde_json::{Value, json};

const ABOVE: u64 = 9_007_199_254_740_993;
const BELOW: u64 = 9_007_199_254_740_992;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-exact-integers-{}",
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
        "resident-sidecar" => {
            NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Resident, 0)
                .unwrap()
        }
        _ => NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
            .unwrap(),
    }
}

async fn run(backend: &NativeBackend, query: &str) -> Vec<Value> {
    parse_and_execute_backend_with_mode(query, backend, &HashMap::new(), QueryMode::ReadWrite)
        .await
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

#[tokio::test]
async fn integers_above_two_to_the_53_stay_apart_in_every_mode() {
    for mode in [
        "memory",
        "resident-embedded",
        "resident-sidecar",
        "paged-sidecar",
    ] {
        for indexed in [false, true] {
            let dir = TempDir::new();
            let backend = open(&dir, mode);
            let label = format!("{mode}, indexed: {indexed}");
            backend
                .ensure_collection("items", CollectionType::Document)
                .await
                .unwrap();
            if indexed {
                let index = IndexDef {
                    index_type: IndexType::Persistent,
                    fields: vec!["id".to_string()],
                    unique: false,
                    sparse: true,
                    name: None,
                };
                backend.ensure_index("items", &index).await.unwrap();
            }
            for (key, id) in [("a", ABOVE), ("b", BELOW)] {
                backend
                    .create_document("items", json!({"_key": key, "id": id}))
                    .await
                    .unwrap();
            }

            assert_eq!(
                run(
                    &backend,
                    &format!("FOR d IN items FILTER d.id == {ABOVE} RETURN d._key")
                )
                .await,
                vec![json!("a")],
                "{label}: =="
            );
            assert_eq!(
                run(
                    &backend,
                    &format!("FOR d IN items FILTER d.id IN [{BELOW}] RETURN d._key")
                )
                .await,
                vec![json!("b")],
                "{label}: IN"
            );
            assert_eq!(
                run(
                    &backend,
                    &format!("FOR d IN items FILTER d.id > {BELOW} RETURN d._key")
                )
                .await,
                vec![json!("a")],
                "{label}: > on the pushed range"
            );
            assert_eq!(
                run(
                    &backend,
                    &format!(
                        "UPSERT {{id: {ABOVE}}} INSERT {{id: {ABOVE}, fresh: true}} \
                         UPDATE {{hit: true}} IN items RETURN NEW._key"
                    )
                )
                .await,
                vec![json!("a")],
                "{label}: UPSERT matches the exact id"
            );
            let b = backend.get_document("items", "b").await.unwrap().unwrap();
            assert_eq!(b.get("hit"), None, "{label}: the neighbour is untouched");
            assert_eq!(
                run(
                    &backend,
                    "FOR d IN items COLLECT id = d.id WITH COUNT INTO n SORT id RETURN [id, n]"
                )
                .await,
                vec![json!([BELOW, 1]), json!([ABOVE, 1])],
                "{label}: COLLECT"
            );

            assert_eq!(
                run(
                    &backend,
                    "INSERT {_key: \"c\", n: 1} INTO items RETURN NEW.n"
                )
                .await,
                vec![json!(1)],
                "{label}: integer literal"
            );
            let c = backend.get_document("items", "c").await.unwrap().unwrap();
            assert_eq!(c["n"].to_string(), "1", "{label}: stored as an integer");
        }
    }
}
