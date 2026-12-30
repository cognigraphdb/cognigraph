//! Store-level export cases the public API cannot produce: documents whose
//! collection has no type row are exported as a document collection, as
//! `load` treats them, in name order among the typed collections.

use crate::storage_rows::VectorWrite;
use cognigraph_core::CollectionType;
use serde_json::{Value, json};

use crate::storage::{RedbStore, StoreOp};

#[test]
fn documents_without_a_type_row_are_a_document_collection_in_name_order() {
    let dir = std::env::temp_dir().join(format!("cognigraph-export-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = RedbStore::open(&dir.join("store.redb")).unwrap();
    let doc = json!({"_key": "k", "v": 1});
    store
        .apply(&[
            StoreOp::PutCollection {
                name: "a",
                collection_type: CollectionType::Edge,
            },
            StoreOp::PutCollection {
                name: "c",
                collection_type: CollectionType::Edge,
            },
            StoreOp::PutDocument {
                collection: "a",
                key: "k",
                doc: &doc,
                vector: VectorWrite::Given,
            },
            StoreOp::PutDocument {
                collection: "b",
                key: "k",
                doc: &doc,
                vector: VectorWrite::Given,
            },
            StoreOp::PutDocument {
                collection: "d",
                key: "k",
                doc: &doc,
                vector: VectorWrite::Given,
            },
        ])
        .unwrap();
    let mut text = Vec::new();
    for chunk in store.export_chunks(None).unwrap() {
        text.extend_from_slice(&chunk.unwrap());
    }
    let snapshot: Value = serde_json::from_slice(&text).unwrap();
    let names: Vec<&String> = snapshot["collections"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    assert_eq!(names, ["a", "b", "c", "d"]);
    // Names in the text in order too: a streaming reader meets them so.
    let text = String::from_utf8(text).unwrap();
    let at = |name: &str| text.find(&format!("\"{name}\":{{\"type\"")).unwrap();
    assert!(
        at("a") < at("b") && at("b") < at("c") && at("c") < at("d"),
        "{text}"
    );
    for (name, kind, count) in [
        ("a", "edge", 1),
        ("b", "document", 1),
        ("c", "edge", 0),
        ("d", "document", 1),
    ] {
        let entry = &snapshot["collections"][name];
        assert_eq!(entry["type"], kind, "{name}");
        assert_eq!(
            entry["documents"].as_object().unwrap().len(),
            count,
            "{name}"
        );
    }
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}
