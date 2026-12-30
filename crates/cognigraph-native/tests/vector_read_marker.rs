//! Reads leave a stored vector out, but say that one is there: a document or
//! edge whose `embedding` is a non-empty array of numbers reads back with a
//! read-only `_vector: {"dimension": n}`, in every storage mode and on every
//! read (point read, listing, update and replace results, vector and text
//! hits, traversal vertices and edges). The marker is no field of the document: a written
//! `_vector` is dropped on every write path, and a snapshot export carries the
//! `embedding` itself and no marker.

use cognigraph_core::{
    BatchOp, CollectionType, Direction, EdgeSource, GraphBackend, TraversalOpts, VectorSearchOpts,
};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

const MARKER: &str = "_vector";

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir() -> TempDir {
    let dir = TempDir(std::env::temp_dir().join(format!("cg-marker-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&dir.0).unwrap();
    dir
}

fn marked(doc: &Value, dimension: usize, what: &str) {
    assert_eq!(
        doc.get(MARKER),
        Some(&json!({"dimension": dimension})),
        "{what}: {doc}"
    );
    assert!(doc.get("embedding").is_none(), "{what}: {doc}");
}

fn unmarked(doc: &Value, what: &str) {
    assert!(doc.is_object(), "{what}: {doc}");
    assert!(doc.get(MARKER).is_none(), "{what}: {doc}");
}

async fn read(backend: &NativeBackend, collection: &str, key: &str) -> Value {
    backend
        .get_document(collection, key)
        .await
        .unwrap()
        .unwrap()
}

async fn exported(backend: &NativeBackend, collection: &str, key: &str) -> Value {
    backend.export_json().await.unwrap()["collections"][collection]["documents"][key].clone()
}

async fn no_marker_stored(backend: &NativeBackend, mode: &str) {
    let snapshot = backend.export_json().await.unwrap();
    assert!(
        !snapshot.to_string().contains(&format!("\"{MARKER}\"")),
        "{mode}: the export stores a marker: {snapshot}"
    );
}

async fn check(backend: &NativeBackend, mode: &str) {
    backend
        .create_document(
            "docs",
            json!({"_key": "a", "text": "alpha words", "embedding": [1, 0.5, -2, 0.25]}),
        )
        .await
        .unwrap();
    for (key, doc) in [
        ("plain", json!({"text": "plain words"})),
        (
            "odd",
            json!({"text": "odd words", "embedding": {"not": "a vector"}}),
        ),
        (
            "mixed",
            json!({"text": "mixed words", "embedding": [1, "two"]}),
        ),
        ("empty", json!({"text": "empty words", "embedding": []})),
        // A written marker is not data: it is dropped, with or without a vector.
        (
            "forged",
            json!({"text": "forged words", MARKER: {"dimension": 99}}),
        ),
    ] {
        let mut doc = doc;
        doc["_key"] = json!(key);
        backend.create_document("docs", doc).await.unwrap();
    }
    backend
        .create_edge(
            "links",
            json!({"_key": "e", "_from": "docs/a", "_to": "docs/plain", "embedding": [0.5, 0.5],
                   MARKER: {"dimension": 7}}),
        )
        .await
        .unwrap();

    marked(
        &read(backend, "docs", "a").await,
        4,
        &format!("{mode}: point read"),
    );
    for key in ["plain", "odd", "mixed", "empty", "forged"] {
        unmarked(
            &read(backend, "docs", key).await,
            &format!("{mode}: point read of {key}"),
        );
    }
    marked(
        &read(backend, "links", "e").await,
        2,
        &format!("{mode}: edge read"),
    );
    for doc in backend.list_documents("docs", None, None).await.unwrap() {
        if doc["_key"] == "a" {
            marked(&doc, 4, &format!("{mode}: listing"));
        } else {
            unmarked(&doc, &format!("{mode}: listing"));
        }
    }
    let hits = backend
        .vector_search(
            "docs",
            &[1.0, 0.5, -2.0, 0.25],
            &VectorSearchOpts {
                threshold: None,
                limit: 1,
                model_name: None,
                filter: Vec::new(),
            },
        )
        .await
        .unwrap();
    marked(&hits[0].document, 4, &format!("{mode}: vector hit"));
    let text = backend
        .text_search("docs", "alpha", &["text".to_string()], 10)
        .await
        .unwrap();
    marked(&text[0].document, 4, &format!("{mode}: text hit"));
    let paths = backend
        .traverse(
            "docs/a",
            &TraversalOpts {
                max_depth: 1,
                min_depth: 1,
                edges: vec![EdgeSource::new("links", Direction::Outbound)],
                min_confidence: None,
                path_decay: 0.8,
                unique_vertices: Default::default(),
                target: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(paths.len(), 1, "{mode}");
    marked(
        &paths[0].vertices[0],
        4,
        &format!("{mode}: traversal start"),
    );
    unmarked(&paths[0].vertices[1], &format!("{mode}: traversal vertex"));
    marked(&paths[0].edges[0], 2, &format!("{mode}: traversal edge"));

    // An update that does not name the vector keeps the marker; a written
    // marker is ignored; naming the vector changes it; null removes it.
    let updated = backend
        .update_document(
            "docs",
            "a",
            json!({"text": "alpha again", MARKER: {"dimension": 5}}),
        )
        .await
        .unwrap();
    marked(&updated, 4, &format!("{mode}: update result"));
    marked(
        &read(backend, "docs", "a").await,
        4,
        &format!("{mode}: after update"),
    );
    let updated = backend
        .update_document("docs", "a", json!({"embedding": [1, 2, 3]}))
        .await
        .unwrap();
    marked(&updated, 3, &format!("{mode}: new vector"));
    let updated = backend
        .update_document("docs", "plain", json!({"embedding": [1, 2]}))
        .await
        .unwrap();
    marked(&updated, 2, &format!("{mode}: first vector"));
    let updated = backend
        .update_document("docs", "plain", json!({"embedding": null}))
        .await
        .unwrap();
    unmarked(&updated, &format!("{mode}: vector set to null"));

    // A client that reads a document and replaces it with what it read sends
    // the marker back and no vector: the replace keeps the stored vector.
    let mut round_trip = read(backend, "docs", "a").await;
    round_trip["text"] = json!("alpha replaced");
    let replaced = backend
        .replace_document("docs", "a", round_trip.clone())
        .await
        .unwrap();
    marked(&replaced, 3, &format!("{mode}: read-back replace result"));
    assert_eq!(
        exported(backend, "docs", "a").await["embedding"],
        json!([1, 2, 3]),
        "{mode}: read-back replace"
    );
    let results = backend
        .execute_batch(vec![BatchOp::Replace {
            collection: "docs".into(),
            key: "a".into(),
            doc: round_trip.clone(),
        }])
        .await
        .unwrap();
    marked(&results[0], 3, &format!("{mode}: read-back batch replace"));
    // Naming a vector replaces it; sending no marker and no vector removes it.
    round_trip["embedding"] = json!([0.25, 0.75]);
    let replaced = backend
        .replace_document("docs", "a", round_trip)
        .await
        .unwrap();
    marked(&replaced, 2, &format!("{mode}: replace with a vector"));
    let replaced = backend
        .replace_document("docs", "a", json!({"text": "gone"}))
        .await
        .unwrap();
    unmarked(&replaced, &format!("{mode}: replace without a vector"));
    unmarked(
        &read(backend, "docs", "a").await,
        &format!("{mode}: after replace"),
    );
    // A marker sent to a document with no stored vector keeps nothing.
    let replaced = backend
        .replace_document(
            "docs",
            "a",
            json!({"text": "still gone", MARKER: {"dimension": 2}}),
        )
        .await
        .unwrap();
    unmarked(
        &replaced,
        &format!("{mode}: marker without a stored vector"),
    );

    // An edge upsert returns and caches the edge as reads see it.
    let upserted = backend
        .upsert_edge(
            "links",
            "docs/a",
            "docs/plain",
            "near",
            json!({"_key": "u", "embedding": [1, 2, 3], MARKER: {"dimension": 9}}),
        )
        .await
        .unwrap();
    marked(&upserted, 3, &format!("{mode}: edge upsert result"));
    let key = upserted["_key"].as_str().unwrap().to_string();
    marked(
        &read(backend, "links", &key).await,
        3,
        &format!("{mode}: upserted edge read"),
    );

    assert_eq!(
        exported(backend, "links", "e").await["embedding"],
        json!([0.5, 0.5]),
        "{mode}"
    );
    no_marker_stored(backend, mode).await;
}

#[tokio::test]
async fn reads_mark_a_stored_vector_in_every_mode() {
    check(&NativeBackend::new(), "memory").await;
    let dir = temp_dir();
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
            // Large enough that reads come from the document cache.
            1 << 20,
        )
        .unwrap(),
        "paged-sidecar",
    )
    .await;
}

/// A store reopened from disk marks its vectors on the first read.
#[tokio::test]
async fn a_reopened_store_marks_its_vectors() {
    let dir = temp_dir();
    for (name, vector_mode, storage_mode) in [
        ("e.redb", VectorMode::Embedded, StorageMode::Resident),
        ("s.redb", VectorMode::Sidecar, StorageMode::Resident),
        ("p.redb", VectorMode::Sidecar, StorageMode::Paged),
    ] {
        let path = dir.0.join(name);
        {
            let backend =
                NativeBackend::open_with_modes(&path, vector_mode, storage_mode, 1024).unwrap();
            backend
                .create_document("docs", json!({"_key": "a", "embedding": [1, 0.5, 0]}))
                .await
                .unwrap();
        }
        let backend =
            NativeBackend::open_with_modes(&path, vector_mode, storage_mode, 1024).unwrap();
        marked(&read(&backend, "docs", "a").await, 3, name);
    }
}

/// Bulk insert and snapshot import store documents as given, except that a
/// marker in them is dropped; what they store is marked on reads.
#[tokio::test]
async fn bulk_insert_and_import_drop_a_written_marker() {
    let source = NativeBackend::new();
    source
        .ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    source
        .bulk_insert(
            "docs",
            vec![
                json!({"_key": "a", "embedding": [1, 2], MARKER: {"dimension": 9}}),
                json!({"_key": "b", MARKER: {"dimension": 9}}),
            ],
        )
        .unwrap();
    marked(&read(&source, "docs", "a").await, 2, "bulk insert");
    unmarked(&read(&source, "docs", "b").await, "bulk insert");
    no_marker_stored(&source, "bulk insert").await;

    let mut snapshot = source.export_json().await.unwrap();
    snapshot["collections"]["docs"]["documents"]["b"][MARKER] = json!({"dimension": 4});
    let target = NativeBackend::new();
    target.import_snapshot(&snapshot).await.unwrap();
    marked(&read(&target, "docs", "a").await, 2, "import");
    unmarked(&read(&target, "docs", "b").await, "import");
    no_marker_stored(&target, "import").await;
}
