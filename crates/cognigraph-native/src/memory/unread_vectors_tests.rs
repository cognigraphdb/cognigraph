//! Reads leave the stored vector out, so they do not parse it either. One row
//! here has a vector that no parser takes: a read that returns the row has not
//! looked at the numbers. Vectors are most of a row's text, and parsing them
//! was most of the time of every walk over a paged collection.

use cognigraph_core::{
    CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp, TraversalOpts,
    VectorSearchOpts,
};
use redb::ReadableTable;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};
use crate::storage::{DOCUMENTS, composite_key};

struct Dir(std::path::PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-unread-vectors-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// No document cache, so every read reaches the store.
    fn open(&self, vectors: VectorMode, storage: StorageMode) -> NativeBackend {
        NativeBackend::open_with_modes(self.0.join("store.redb"), vectors, storage, 0).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Puts a second point into the first number of a stored vector.
fn damage(backend: &NativeBackend, collection: &str, key: &str) {
    let txn = backend.require_store().unwrap().db.begin_write().unwrap();
    {
        let mut table = txn.open_table(DOCUMENTS).unwrap();
        let row = composite_key(collection, key);
        let text = table
            .get(row.as_str())
            .unwrap()
            .unwrap()
            .value()
            .to_string();
        let damaged = text.replacen("0.25,", "0.2.5,", 1);
        assert_ne!(text, damaged);
        table.insert(row.as_str(), damaged.as_str()).unwrap();
    }
    txn.commit().unwrap();
}

fn filter(field: &str, op: PredicateOp, value: Value) -> Vec<FieldPredicate> {
    let path = vec![field.to_string()];
    vec![FieldPredicate { path, op, value }]
}

fn nearest(filter: Vec<FieldPredicate>) -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit: 1,
        model_name: None,
        filter,
    }
}

fn index(field: &str, unique: bool) -> IndexDef {
    IndexDef {
        fields: vec![field.into()],
        unique,
        sparse: false,
        index_type: IndexType::Persistent,
        name: None,
    }
}

/// 200 documents and their edges in a ring, each with a vector; `d007` and the
/// edge from it are damaged.
async fn seed(backend: &NativeBackend) {
    backend
        .ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection("links", CollectionType::Edge)
        .await
        .unwrap();
    let vector = |i: usize| json!([0.25, i, 1]);
    let docs = (0..200)
        .map(|i| json!({"_key": format!("d{i:03}"), "n": i, "even": i % 2 == 0, "text": format!("word{i}"), "embedding": vector(i)}))
        .collect();
    backend.bulk_insert("docs", docs).unwrap();
    let links = (0..200)
        .map(|i| json!({"_key": format!("l{i:03}"), "_from": format!("docs/d{i:03}"), "_to": format!("docs/d{:03}", (i + 1) % 200), "relation_type": "next", "embedding": vector(i)}))
        .collect();
    backend.bulk_insert("links", links).unwrap();
}

/// What a read returns for `d007`.
fn seven() -> Value {
    json!({"_id": "docs/d007", "_key": "d007", "n": 7, "even": false, "text": "word7", "_vector": {"dimension": 3}})
}

#[tokio::test]
async fn no_read_of_a_paged_store_parses_a_vector_that_it_leaves_out() {
    let dir = Dir::new();
    {
        let backend = dir.open(VectorMode::Sidecar, StorageMode::Paged);
        seed(&backend).await;
        // The sidecar is built from whole vectors.
        let any = nearest(vec![]);
        backend
            .vector_search("docs", &[1.0, 0.0, 0.0], &any)
            .await
            .unwrap();
        damage(&backend, "docs", "d007");
        damage(&backend, "links", "l007");
    }
    let backend = dir.open(VectorMode::Sidecar, StorageMode::Paged);
    let whole = |rows: Vec<Value>| {
        assert!(rows.contains(&seven()), "{:?}", rows.first());
        rows.len()
    };

    let one = backend.get_document("docs", "d007").await.unwrap();
    assert_eq!(one, Some(seven()));
    let all = backend.list_documents("docs", None, None).await.unwrap();
    assert_eq!(whole(all), 200);
    let fields = ["n".to_string()];
    let projected = json!({"_id": "docs/d007", "_key": "d007", "n": 7});
    let some = backend.list_documents_projected("docs", &fields, Some(8), None);
    assert_eq!(some.await.unwrap()[7], projected);
    let after = backend.list_documents_after_key("docs", Some("d006"), &fields, 1);
    assert_eq!(after.await.unwrap(), [projected]);
    let scanned = filter("text", PredicateOp::Eq, json!("word7"));
    let found = backend.list_documents_filtered("docs", &scanned, None, None, None);
    assert_eq!(whole(found.await.unwrap()), 1);

    // An unindexed filter that few pass walks the collection.
    let odd_one = nearest(filter("n", PredicateOp::Eq, json!(9)));
    let hits = backend
        .vector_search("docs", &[0.0, 1.0, 0.0], &odd_one)
        .await;
    assert_eq!(hits.unwrap()[0].document["_key"], "d009");

    // Entries for equality and for the order are built on first use, those of
    // a unique index when it is declared.
    backend
        .ensure_index("docs", &index("text", false))
        .await
        .unwrap();
    let found = backend.list_documents_filtered("docs", &scanned, None, None, None);
    assert_eq!(whole(found.await.unwrap()), 1);
    backend
        .ensure_index("docs", &index("n", true))
        .await
        .unwrap();
    let range = filter("text", PredicateOp::Lt, json!("word1"));
    let found = backend.list_documents_filtered("docs", &range, None, None, None);
    assert_eq!(found.await.unwrap().len(), 1);

    let text = backend
        .text_search("docs", "word7", &["text".to_string()], 3)
        .await;
    assert_eq!(text.unwrap()[0].document, seven());

    // The edges by their ends, and by all three of their parts.
    let next: TraversalOpts =
        serde_json::from_value(json!({"edges": [{"collection": "links"}], "max_depth": 1}))
            .unwrap();
    let from_seven = backend.traverse("docs/d007", &next).await.unwrap();
    assert_eq!(from_seven.len(), 1);
    let edge = backend
        .upsert_edge("links", "docs/d009", "docs/d010", "next", json!({"w": 1}))
        .await;
    assert_eq!(edge.unwrap()["_key"], "l009");

    // A search that has to rank the row reports it.
    let ranks_it = nearest(filter("n", PredicateOp::Eq, json!(7)));
    let error = backend
        .vector_search("docs", &[1.0, 0.0, 0.0], &ranks_it)
        .await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("stored document `docs/d007`"), "{error}");
}

#[tokio::test]
async fn a_resident_store_with_a_sidecar_opens_without_parsing_vectors() {
    let dir = Dir::new();
    {
        let backend = dir.open(VectorMode::Sidecar, StorageMode::Resident);
        seed(&backend).await;
        damage(&backend, "docs", "d007");
    }
    let backend = dir.open(VectorMode::Sidecar, StorageMode::Resident);
    let one = backend.get_document("docs", "d007").await.unwrap();
    assert_eq!(one, Some(seven()));
    backend
        .ensure_index("docs", &index("text", false))
        .await
        .unwrap();
    let scanned = filter("text", PredicateOp::Eq, json!("word7"));
    let found = backend.list_documents_filtered("docs", &scanned, None, None, None);
    assert_eq!(found.await.unwrap(), [seven()]);
    drop(backend);
    // Where the vectors are held in memory, all of them are read.
    let embedded = NativeBackend::open_with_modes(
        dir.0.join("store.redb"),
        VectorMode::Embedded,
        StorageMode::Resident,
        0,
    );
    let error = embedded.err().expect("a vector cannot be read").to_string();
    assert!(error.contains("stored document `docs/d007`"), "{error}");
}

/// An index over the vector stands beside one over another field, and both are
/// built at once by the first read after the store was opened.
#[tokio::test]
async fn an_index_over_the_vector_does_not_change_what_a_filter_finds() {
    for storage in [StorageMode::Paged, StorageMode::Resident] {
        let dir = Dir::new();
        {
            let backend = dir.open(VectorMode::Sidecar, storage);
            seed(&backend).await;
            for field in ["n", "embedding"] {
                let declared = backend.ensure_index("docs", &index(field, false)).await;
                declared.unwrap();
            }
        }
        let backend = dir.open(VectorMode::Sidecar, storage);
        let by_number = filter("n", PredicateOp::Eq, json!(7));
        let found = backend.list_documents_filtered("docs", &by_number, None, None, None);
        assert_eq!(found.await.unwrap(), [seven()], "{storage:?}");
        // No read shows the vector, so no filter finds one.
        let by_vector = filter("embedding", PredicateOp::Eq, json!([0.25, 7, 1]));
        let found = backend.list_documents_filtered("docs", &by_vector, None, None, None);
        assert_eq!(found.await.unwrap(), [] as [Value; 0], "{storage:?}");
    }
}

/// An `embedding` that is a text is left out of reads too, and a search in the
/// texts finds what reads show.
#[tokio::test]
async fn a_text_search_does_not_find_what_reads_leave_out() {
    for storage in [StorageMode::Paged, StorageMode::Resident] {
        let dir = Dir::new();
        let backend = dir.open(VectorMode::Sidecar, storage);
        seed(&backend).await;
        let doc = json!({"_key": "odd", "embedding": "hello", "text": "greeting"});
        backend.create_document("docs", doc).await.unwrap();
        let fields = ["embedding".to_string(), "text".to_string()];
        let found = backend.text_search("docs", "hello", &fields, 5).await;
        assert!(found.unwrap().is_empty(), "{storage:?}");
        let found = backend.text_search("docs", "greeting", &fields, 5).await;
        assert_eq!(found.unwrap().len(), 1, "{storage:?}");
    }
}

/// An index over the vector needs it.
#[tokio::test]
async fn an_index_over_the_vector_still_reads_it() {
    for storage in [StorageMode::Paged, StorageMode::Resident] {
        let dir = Dir::new();
        let backend = dir.open(VectorMode::Sidecar, storage);
        seed(&backend).await;
        let same = json!({"_key": "same", "embedding": [0.25, 7, 1]});
        backend.create_document("docs", same).await.unwrap();
        let refused = backend
            .ensure_index("docs", &index("embedding", true))
            .await;
        let error = refused.unwrap_err().to_string();
        assert!(error.contains("embedding"), "{error}");
        backend.delete_document("docs", "same").await.unwrap();
        backend
            .ensure_index("docs", &index("embedding", true))
            .await
            .unwrap();
        let again = json!({"_key": "again", "embedding": [0.25, 7, 1]});
        assert!(backend.create_document("docs", again).await.is_err());
    }
}
