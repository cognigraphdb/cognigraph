//! Stored doubles keep their exact value through every storage mode, a
//! reopen, and a snapshot export written as text and imported elsewhere.

use cognigraph_core::GraphBackend;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-float-roundtrip-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const DOUBLES: &str = include_str!("../../../fixtures/doubles.json");

fn open(dir: &std::path::Path, mode: &str) -> NativeBackend {
    let path = dir.join("store.redb");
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

async fn values(backend: &NativeBackend) -> String {
    let doc = backend.get_document("m", "f").await.unwrap().unwrap();
    serde_json::to_string(&doc["values"]).unwrap()
}

#[tokio::test]
async fn doubles_survive_storage_reopen_and_a_snapshot_as_text() {
    let doubles: Value = serde_json::from_str(DOUBLES).unwrap();
    for mode in [
        "memory",
        "resident-embedded",
        "resident-sidecar",
        "paged-sidecar",
    ] {
        let source = TempDir::new();
        let backend = open(source.path(), mode);
        backend
            .create_document("m", json!({"_key": "f", "values": doubles}))
            .await
            .unwrap();
        assert_eq!(values(&backend).await, DOUBLES.trim(), "{mode}");

        let text = serde_json::to_string(&backend.export_snapshot().await.unwrap()).unwrap();
        let target = TempDir::new();
        let restored = open(target.path(), mode);
        restored
            .import_snapshot(&serde_json::from_str(&text).unwrap())
            .await
            .unwrap();
        assert_eq!(values(&restored).await, DOUBLES.trim(), "{mode}: imported");

        if mode != "memory" {
            drop(backend);
            drop(restored);
            assert_eq!(
                values(&open(source.path(), mode)).await,
                DOUBLES.trim(),
                "{mode}: reopened"
            );
            assert_eq!(
                values(&open(target.path(), mode)).await,
                DOUBLES.trim(),
                "{mode}: imported, reopened"
            );
        }
    }
}
