//! A chunked export, in every storage mode, joins into exactly the data that
//! was stored (documents, types, indexes, empty collections), is a snapshot
//! of the moment it started, and lets writers proceed while it is read.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cognigraph_core::GraphBackend;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Map, Value, json};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cognigraph-stream-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn backends(dir: &TempDir) -> Vec<(&'static str, NativeBackend)> {
    let path = |name: &str| dir.0.join(name);
    vec![
        ("in-memory", NativeBackend::new()),
        (
            "resident",
            NativeBackend::open(path("resident.redb")).unwrap(),
        ),
        (
            "resident sidecar",
            NativeBackend::open_with_mode(path("sidecar.redb"), VectorMode::Sidecar).unwrap(),
        ),
        (
            "paged",
            NativeBackend::open_with_modes(
                path("paged.redb"),
                VectorMode::Sidecar,
                StorageMode::Paged,
                64 * 1024,
            )
            .unwrap(),
        ),
    ]
}

fn source() -> Value {
    let notes: Map<String, Value> = (0..400)
        .map(|i| {
            let key = format!("n{i:03}");
            let mut doc = json!({"_key": key, "_id": format!("notes/{key}"), "email": format!("{i}@x"),
                                 "text": "w".repeat(300), "score": i as f64 / 7.0, "tags": [i, null, {"d": [true]}]});
            if i % 50 == 0 {
                doc["embedding"] = json!([0.25, -1.0, 3.5]);
            }
            (key, doc)
        })
        .collect();
    json!({"collections": {
        "notes": {"type": "document", "documents": notes, "indexes": [
            {"index_type": "persistent", "fields": ["text"], "unique": false, "sparse": false, "name": "zz_text"},
            {"index_type": "persistent", "fields": ["email"], "unique": true, "sparse": false, "name": "aa_email"}
        ]},
        "links": {"type": "edge", "documents": {
            "l1": {"_key": "l1", "_id": "links/l1", "_from": "notes/n001", "_to": "notes/n002"}
        }},
        "empty": {"type": "document", "documents": {}},
        "a b \"c\"": {"type": "document", "documents": {"k": {"_key": "k", "_id": "a b \"c\"/k", "v": "é\n\u{1}"}}}
    }})
}

fn joined(chunks: cognigraph_core::snapshot::SnapshotChunks) -> (Value, usize) {
    let mut text = Vec::new();
    let mut largest = 0;
    for chunk in chunks {
        let chunk = chunk.unwrap();
        largest = largest.max(chunk.len());
        text.extend_from_slice(&chunk);
    }
    (serde_json::from_slice(&text).unwrap(), largest)
}

/// Index definitions compared by name and content, not by array order.
fn normalized(mut snapshot: Value) -> Value {
    for entry in snapshot["collections"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        if let Some(indexes) = entry.get_mut("indexes").and_then(Value::as_array_mut) {
            indexes.sort_by_key(|def| def["name"].as_str().unwrap_or_default().to_string());
        }
    }
    snapshot
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chunked_export_is_exactly_what_was_stored_in_every_mode() {
    let dir = TempDir::new();
    let expected = normalized(source());
    for (mode, backend) in backends(&dir) {
        backend.import_snapshot(&source()).await.unwrap();
        let (exported, largest) = joined(backend.export_snapshot_chunks().await.unwrap());
        assert_eq!(normalized(exported), expected, "{mode}");
        assert!(
            largest < 2 * cognigraph_core::snapshot::CHUNK_BYTES,
            "{mode}: {largest}"
        );
        // The value export agrees.
        assert_eq!(
            normalized(backend.export_snapshot().await.unwrap()),
            expected,
            "{mode}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn writers_proceed_while_an_export_is_read_and_it_keeps_its_starting_point() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        let backend = Arc::new(backend);
        backend.import_snapshot(&source()).await.unwrap();
        let mut chunks = backend.export_snapshot_chunks().await.unwrap();
        let mut text = chunks.next().unwrap().unwrap();

        let (sent, written) = std::sync::mpsc::channel();
        let writer = backend.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let result = runtime.block_on(async {
                writer
                    .create_document("notes", json!({"_key": "late", "email": "late@x"}))
                    .await?;
                writer.delete_document("notes", "n399").await?;
                writer
                    .create_document("arrived", json!({"_key": "a"}))
                    .await
            });
            let _ = sent.send(result.map(|_| ()));
        });
        written
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("{mode}: a writer waited for the export"))
            .unwrap();

        for chunk in chunks {
            text.extend_from_slice(&chunk.unwrap());
        }
        let exported: Value = serde_json::from_slice(&text).unwrap();
        assert_eq!(normalized(exported), normalized(source()), "{mode}");
        let after = backend.export_snapshot().await.unwrap();
        assert!(
            after["collections"]["notes"]["documents"]
                .get("late")
                .is_some(),
            "{mode}"
        );
        assert!(
            after["collections"]["notes"]["documents"]
                .get("n399")
                .is_none(),
            "{mode}"
        );
        assert!(after["collections"].get("arrived").is_some(), "{mode}");
    }
}
