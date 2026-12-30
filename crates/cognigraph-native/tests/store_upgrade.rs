//! A store of the format before the current one gives the same after its move:
//! every read, search and export, in every storage mode, and the files made
//! from it are not made again.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cognigraph_core::{
    CollectionType, Direction, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
    VectorSearchOpts,
};
use cognigraph_native::repair::OfflineStore;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode, earlier_format, upgrade_store};
use redb::{Database, TableDefinition};
use serde_json::{Value, json};
use uuid::Uuid;

const DOCUMENTS: TableDefinition<'_, &str, &str> = TableDefinition::new("documents");
const VECTORS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("vectors");
const META: TableDefinition<'_, &str, u32> = TableDefinition::new("meta");

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-store-upgrade-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Each file but the store, with the moment it was written.
    fn made_from_the_store(&self) -> Vec<(PathBuf, SystemTime)> {
        let entry = |entry: std::io::Result<fs::DirEntry>| {
            let entry = entry.unwrap();
            (entry.path(), entry.metadata().unwrap().modified().unwrap())
        };
        let mut files: Vec<_> = fs::read_dir(&self.0).unwrap().map(entry).collect();
        files.retain(|(path, _)| !path.ends_with("store.redb"));
        files.sort();
        files
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path, vectors: VectorMode, storage: StorageMode) -> NativeBackend {
    NativeBackend::open_with_modes(path.join("store.redb"), vectors, storage, 0).unwrap()
}

/// Puts the documents of a store back into one row each, with their vectors,
/// as format 3 has them.
fn make_format_three(path: &Path, snapshot: &Value) {
    let store = Database::open(path.join("store.redb")).unwrap();
    let txn = store.begin_write().unwrap();
    {
        let mut table = txn.open_table(DOCUMENTS).unwrap();
        for (name, collection) in snapshot["collections"].as_object().unwrap() {
            for (key, doc) in collection["documents"].as_object().unwrap() {
                let row = format!("{name}\0{key}");
                let replaced = table.insert(row.as_str(), doc.to_string().as_str());
                assert!(replaced.unwrap().is_some());
            }
        }
        let mut meta = txn.open_table(META).unwrap();
        assert_eq!(
            meta.insert("schema_version", 3).unwrap().unwrap().value(),
            4
        );
    }
    assert!(txn.delete_table(VECTORS).unwrap());
    txn.commit().unwrap();
}

async fn seed(backend: &NativeBackend) {
    for (name, kind) in [
        ("docs", CollectionType::Document),
        ("links", CollectionType::Edge),
        ("empty", CollectionType::Document),
    ] {
        backend.ensure_collection(name, kind).await.unwrap();
    }
    let docs = (0..60).map(|i| {
        let mut doc = json!({"_key": format!("d{i:02}"), "n": i % 7, "text": format!("batch {i}")});
        match i % 5 {
            0 => {}
            1 => doc["embedding"] = json!("not a vector"),
            2 => doc["embedding"] = json!([1, i, 0]),
            _ => doc["embedding"] = json!([0.25, i as f64 / 3.0, 1.0e-7]),
        }
        doc
    });
    backend.bulk_insert("docs", docs.collect()).unwrap();
    let links = (0..59).map(|i| {
        json!({"_key": format!("l{i:02}"), "_from": format!("docs/d{i:02}"),
            "_to": format!("docs/d{:02}", i + 1), "embedding": [i, 1.5]})
    });
    backend.bulk_insert("links", links.collect()).unwrap();
    let index = IndexDef {
        fields: vec!["n".into(), "text".into()],
        unique: true,
        sparse: false,
        index_type: IndexType::Persistent,
        name: None,
    };
    backend.ensure_index("docs", &index).await.unwrap();
}

/// What the backend answers to one question of each kind.
async fn answers(backend: &NativeBackend) -> Vec<Value> {
    let filter = |value: Value| FieldPredicate {
        path: vec!["n".to_string()],
        op: PredicateOp::Eq,
        value,
    };
    let near = |filter: Vec<FieldPredicate>| VectorSearchOpts {
        threshold: None,
        limit: 8,
        model_name: None,
        filter,
    };
    let query = [0.2, 3.0, 0.1];
    let (any, three) = (near(vec![]), near(vec![filter(json!(3))]));
    let all = backend.vector_search("docs", &query, &any);
    let some = backend.vector_search("docs", &query, &three);
    let links = backend.vector_search("links", &[3.0, 1.0], &any);
    let fields = ["text".to_string()];
    let text = backend.text_search("docs", "batch 13", &fields, 5);
    let by_index = [filter(json!(4))];
    let filtered = backend.list_documents_filtered("docs", &by_index, None, None, None);
    let edges = backend.get_edges("links", "docs/d13", Direction::Any);
    vec![
        json!(all.await.unwrap()),
        json!(some.await.unwrap()),
        json!(links.await.unwrap()),
        json!(text.await.unwrap()),
        json!(filtered.await.unwrap()),
        json!(backend.get_document("docs", "d13").await.unwrap()),
        json!(backend.list_documents("links", None, None).await.unwrap()),
        json!(edges.await.unwrap()),
        json!(backend.list_indexes("docs").await.unwrap()),
        json!(backend.list_collections().await.unwrap()),
        backend.export_snapshot().await.unwrap(),
    ]
}

#[tokio::test]
async fn a_moved_store_answers_as_before() {
    for (vectors, storage) in [
        (VectorMode::Embedded, StorageMode::Resident),
        (VectorMode::Sidecar, StorageMode::Resident),
        (VectorMode::Sidecar, StorageMode::Paged),
    ] {
        let context = format!("{vectors:?} {storage:?}");
        let dir = Dir::new();
        let backend = open(&dir.0, vectors, storage);
        seed(&backend).await;
        let before = answers(&backend).await;
        drop(backend);
        make_format_three(&dir.0, before.last().unwrap());
        let files = dir.made_from_the_store();
        // The text index, and the vectors of both collections.
        let made = if vectors == VectorMode::Sidecar { 3 } else { 1 };
        assert_eq!(files.len(), made, "{context}: {files:?}");

        let backend = open(&dir.0, vectors, storage);
        assert_eq!(answers(&backend).await, before, "{context}");
        drop(backend);
        assert_eq!(dir.made_from_the_store(), files, "{context}");
        assert_eq!(upgrade_store(&dir.0.join("store.redb")).unwrap(), None);
        // Writes work on what was moved.
        let backend = open(&dir.0, vectors, storage);
        let update = json!({"n": 100});
        backend
            .update_document("docs", "d13", update)
            .await
            .unwrap();
        let exported = |snapshot: &Value| {
            let docs = &snapshot["collections"]["docs"]["documents"];
            docs["d13"].as_object().unwrap().clone()
        };
        let mut expected = exported(before.last().unwrap());
        expected.insert("n".into(), json!(100));
        let mut after = exported(&backend.export_snapshot().await.unwrap());
        for stamp in ["created_at", "updated_at"] {
            assert!(after.remove(stamp).is_some());
        }
        assert_eq!(after, expected, "{context}");
    }
}

/// The tools for a damaged store take one of an earlier format as it is, with
/// each vector in the text of its document. Only the copy without a damaged
/// document is of the current format.
#[tokio::test]
async fn the_repair_tools_read_a_store_of_the_format_before() {
    let dir = Dir::new();
    let path = dir.0.join("store.redb");
    let backend = NativeBackend::open(&path).unwrap();
    let kind = CollectionType::Document;
    backend.ensure_collection("docs", kind).await.unwrap();
    let index = IndexDef {
        fields: vec!["embedding".into()],
        unique: true,
        sparse: false,
        index_type: IndexType::Persistent,
        name: Some("vectors".into()),
    };
    backend.ensure_index("docs", &index).await.unwrap();
    let doc = |key: &str, x: f64| json!({"_key": key, "embedding": [x, 1.0], "n": 1});
    let docs = vec![doc("a", 1.0), doc("bad", 2.0), doc("c", 3.0)];
    backend.bulk_insert("docs", docs).unwrap();
    let snapshot = backend.export_snapshot().await.unwrap();
    drop(backend);
    make_format_three(&dir.0, &snapshot);
    let damaged = r#"{"_key":"bad","embedding":[2.0,1.0],"n":}"#;
    // An earlier version could let two documents share a vector.
    let twin = doc("c", 1.0).to_string();
    let store = Database::open(&path).unwrap();
    let txn = store.begin_write().unwrap();
    {
        let mut table = txn.open_table(DOCUMENTS).unwrap();
        table.insert("docs\0bad", damaged).unwrap();
        table.insert("docs\0c", twin.as_str()).unwrap();
    }
    txn.commit().unwrap();
    drop(store);

    let before = fs::read(&path).unwrap();
    let store = OfflineStore::open(&path).unwrap();
    let damaged_rows = |store: &OfflineStore| {
        let rows = store.unreadable_rows().unwrap();
        rows.into_iter().map(|row| row.key).collect::<Vec<_>>()
    };
    assert_eq!(damaged_rows(&store), ["bad"]);
    let row = |store: &OfflineStore, key: &str| store.raw_row("docs", key).unwrap().unwrap();
    assert_eq!(row(&store, "bad"), damaged);
    assert_eq!(row(&store, "c"), twin);
    let shared = store.shared_unique_values().unwrap();
    assert_eq!(shared.len(), 1, "{shared:?}");
    assert_eq!(shared[0].keys, ["a", "c"]);

    let copy = dir.0.join("copy.redb");
    fs::File::create(&copy).unwrap();
    store.write_without(&path, &copy, "docs", "bad").unwrap();
    drop(store);
    assert_eq!(fs::read(&path).unwrap(), before, "the store is only read");
    assert_eq!(earlier_format(&path).unwrap(), Some(3));
    assert_eq!(earlier_format(&copy).unwrap(), None);
    let store = OfflineStore::open(&copy).unwrap();
    assert_eq!(damaged_rows(&store), [""; 0]);
    let whole: Value = serde_json::from_str(&row(&store, "c")).unwrap();
    assert_eq!(whole, doc("c", 1.0));
    assert_eq!(store.shared_unique_values().unwrap(), shared);
}
