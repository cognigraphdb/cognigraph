//! Stored vectors are left out of reads in every storage mode: a point read,
//! a listing, an update's or replace's result, a vector or text hit and a
//! traversal vertex carry no `embedding`. The vector is still kept: vector
//! search finds it with the same score, a partial update that does not name
//! it leaves it searchable, and a snapshot export returns it exactly as it
//! was written, integers and non-numeric values included. Replacing a
//! document without one, or deleting it, takes it out of search.

use cognigraph_core::{Direction, EdgeSource, GraphBackend, TraversalOpts, VectorSearchOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn search(limit: usize) -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit,
        model_name: None,
        filter: Vec::new(),
    }
}

fn assert_no_vector(doc: &Value, what: &str) {
    assert!(doc.is_object(), "{what}: {doc}");
    assert!(
        doc.get("embedding").is_none(),
        "{what} carries the vector: {doc}"
    );
}

async fn exported(backend: &NativeBackend, collection: &str, key: &str) -> Value {
    backend.export_json().await.unwrap()["collections"][collection]["documents"][key].clone()
}

async fn check(backend: &NativeBackend, mode: &str) {
    // Integers and floats, as written; a non-numeric `embedding` is a value
    // like any other and is kept, but it is still not returned on reads.
    let written = json!([1, 0.5, -2, 0.25]);
    backend
        .create_document(
            "docs",
            json!({"_key": "a", "text": "alpha words", "embedding": written, "model_name": "m"}),
        )
        .await
        .unwrap();
    backend
        .create_document(
            "docs",
            json!({"_key": "b", "text": "beta words", "embedding": [0.0, 1.0, 0.0, 0.0]}),
        )
        .await
        .unwrap();
    backend
        .create_document(
            "docs",
            json!({"_key": "odd", "text": "odd words", "embedding": {"not": "a vector"}}),
        )
        .await
        .unwrap();
    backend
        .create_edge(
            "links",
            json!({"_from": "docs/a", "_to": "docs/b", "relation_type": "next"}),
        )
        .await
        .unwrap();

    for key in ["a", "b", "odd"] {
        let doc = backend.get_document("docs", key).await.unwrap().unwrap();
        assert_no_vector(&doc, &format!("{mode}: point read of {key}"));
    }
    for doc in backend.list_documents("docs", None, None).await.unwrap() {
        assert_no_vector(&doc, &format!("{mode}: listing"));
    }
    let hits = backend
        .vector_search("docs", &[1.0, 0.5, -2.0, 0.25], &search(10))
        .await
        .unwrap();
    assert_eq!(hits.len(), 2, "{mode}: {hits:?}");
    assert_eq!(hits[0].document["_key"], "a", "{mode}");
    assert!(
        (hits[0].score - 1.0).abs() < 1e-12,
        "{mode}: {}",
        hits[0].score
    );
    for hit in &hits {
        assert_no_vector(&hit.document, &format!("{mode}: vector hit"));
    }
    let text = backend
        .text_search("docs", "words", &["text".to_string()], 10)
        .await
        .unwrap();
    assert_eq!(text.len(), 3, "{mode}");
    for hit in &text {
        assert_no_vector(&hit.document, &format!("{mode}: text hit"));
    }
    let paths = backend
        .traverse(
            "docs/a",
            &TraversalOpts {
                max_depth: 1,
                min_depth: 0,
                edges: vec![EdgeSource::new("links", Direction::Outbound)],
                min_confidence: None,
                path_decay: 0.8,
                unique_vertices: Default::default(),
                target: None,
            },
        )
        .await
        .unwrap();
    assert!(!paths.is_empty(), "{mode}");
    for path in &paths {
        for vertex in &path.vertices {
            assert_no_vector(vertex, &format!("{mode}: traversal vertex"));
        }
    }

    // A partial update that does not name the vector keeps it, exactly.
    let updated = backend
        .update_document("docs", "a", json!({"text": "alpha again"}))
        .await
        .unwrap();
    assert_no_vector(&updated, &format!("{mode}: update result"));
    assert_eq!(
        exported(backend, "docs", "a").await["embedding"],
        written,
        "{mode}"
    );
    assert_eq!(
        exported(backend, "docs", "odd").await["embedding"],
        json!({"not": "a vector"}),
        "{mode}"
    );
    let hits = backend
        .vector_search("docs", &[1.0, 0.5, -2.0, 0.25], &search(1))
        .await
        .unwrap();
    assert_eq!(hits[0].document["_key"], "a", "{mode}");
    assert_eq!(hits[0].document["text"], "alpha again", "{mode}");

    // An update that names it replaces it.
    backend
        .update_document("docs", "b", json!({"embedding": [3, 0, 0, 0]}))
        .await
        .unwrap();
    assert_eq!(
        exported(backend, "docs", "b").await["embedding"],
        json!([3, 0, 0, 0]),
        "{mode}"
    );
    let hits = backend
        .vector_search("docs", &[1.0, 0.0, 0.0, 0.0], &search(1))
        .await
        .unwrap();
    assert_eq!(hits[0].document["_key"], "b", "{mode}");

    // Replacing without one, and deleting, take it out of search.
    let replaced = backend
        .replace_document("docs", "a", json!({"text": "no vector"}))
        .await
        .unwrap();
    assert_no_vector(&replaced, &format!("{mode}: replace result"));
    assert!(
        exported(backend, "docs", "a")
            .await
            .get("embedding")
            .is_none(),
        "{mode}"
    );
    backend.delete_document("docs", "b").await.unwrap();
    let hits = backend
        .vector_search("docs", &[1.0, 0.5, -2.0, 0.25], &search(10))
        .await
        .unwrap();
    assert!(hits.is_empty(), "{mode}: {hits:?}");
}

#[tokio::test]
async fn stored_vectors_are_left_out_of_reads_in_every_mode() {
    check(&NativeBackend::new(), "memory").await;
    let dir = TempDir(std::env::temp_dir().join(format!("cg-vectors-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&dir.0).unwrap();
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
            1024,
        )
        .unwrap(),
        "paged-sidecar",
    )
    .await;
}

/// A resident embedded store reopened from disk keeps its vectors out of
/// the document tree too, and still searches and exports them.
#[tokio::test]
async fn a_reopened_embedded_store_keeps_vectors_out_of_reads() {
    let dir = TempDir(std::env::temp_dir().join(format!("cg-vectors-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("r.redb");
    {
        let backend = NativeBackend::open(&path).unwrap();
        backend
            .create_document("docs", json!({"_key": "a", "embedding": [1, 0.5]}))
            .await
            .unwrap();
    }
    let backend = NativeBackend::open(&path).unwrap();
    let doc = backend.get_document("docs", "a").await.unwrap().unwrap();
    assert_no_vector(&doc, "reopened point read");
    let hits = backend
        .vector_search("docs", &[1.0, 0.5], &search(1))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        exported(&backend, "docs", "a").await["embedding"],
        json!([1, 0.5])
    );
}

/// An in-memory backend's snapshot round-trips the vectors exactly into a
/// fresh one, which searches them.
#[tokio::test]
async fn an_in_memory_snapshot_round_trips_vectors() {
    let source = NativeBackend::new();
    source
        .create_document(
            "docs",
            json!({"_key": "a", "embedding": [2, -0.125, 9007199254740993_u64]}),
        )
        .await
        .unwrap();
    let snapshot = source.export_json().await.unwrap();
    assert_eq!(
        snapshot["collections"]["docs"]["documents"]["a"]["embedding"],
        json!([2, -0.125, 9007199254740993_u64])
    );
    let target = NativeBackend::new();
    target.import_snapshot(&snapshot).await.unwrap();
    assert_eq!(target.export_json().await.unwrap(), snapshot);
    assert_no_vector(
        &target.get_document("docs", "a").await.unwrap().unwrap(),
        "imported point read",
    );
    let hits = target
        .vector_search("docs", &[2.0, -0.125, 9007199254740993.0], &search(1))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
}
