//! A native store in each storage mode.

use std::path::PathBuf;
use std::sync::Arc;

use cognigraph_core::GraphBackend;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};

/// A folder that goes with the test.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> Self {
        let name = format!("cognigraph-lua-{}", uuid::Uuid::new_v4());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn stores(folder: &Folder) -> Vec<(&'static str, Arc<dyn GraphBackend>)> {
    let open = |name: &str, vector, storage| -> Arc<dyn GraphBackend> {
        let path = folder.0.join(name).with_extension("redb");
        Arc::new(NativeBackend::open_with_modes(path, vector, storage, 1 << 20).unwrap())
    };
    vec![
        ("memory", Arc::new(NativeBackend::new())),
        (
            "embedded",
            open("embedded", VectorMode::Embedded, StorageMode::Resident),
        ),
        (
            "sidecar",
            open("sidecar", VectorMode::Sidecar, StorageMode::Resident),
        ),
        (
            "paged",
            open("paged", VectorMode::Sidecar, StorageMode::Paged),
        ),
    ]
}
