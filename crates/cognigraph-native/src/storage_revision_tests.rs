//! Per-collection revisions: moved only by commits that name the collection,
//! and reset when a commit did not maintain them.

use super::*;
use crate::storage_rows::VectorWrite;

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-storage-rev-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn put_doc(store: &RedbStore, collection: &str, key: &str) {
    let doc = serde_json::json!({ "_key": key });
    store
        .apply(&[StoreOp::PutDocument {
            collection,
            key,
            doc: &doc,
            vector: VectorWrite::Given,
        }])
        .unwrap();
}

fn with_collections(store: &RedbStore, names: &[&str]) {
    let ops: Vec<StoreOp<'_>> = names
        .iter()
        .map(|name| StoreOp::PutCollection {
            name,
            collection_type: CollectionType::Document,
        })
        .collect();
    store.apply(&ops).unwrap();
}

#[test]
fn a_commit_moves_only_the_revisions_of_the_collections_it_names() {
    let dir = TempDir::new();
    let path = dir.0.join("db.redb");
    let store = RedbStore::open(&path).unwrap();
    with_collections(&store, &["a", "b", "c"]);
    let a = store.collection_revision("a").unwrap();
    let c = store.collection_revision("c").unwrap();

    put_doc(&store, "b", "1");
    assert_eq!(store.collection_revision("a").unwrap(), a);
    assert_eq!(
        store.collection_revision("b").unwrap(),
        store.data_revision().unwrap()
    );

    // One commit naming two collections gives both the same new revision.
    let doc = serde_json::json!({});
    store
        .apply(&[
            StoreOp::PutDocument {
                collection: "a",
                key: "1",
                doc: &doc,
                vector: VectorWrite::Given,
            },
            StoreOp::DeleteDocument {
                collection: "b",
                key: "1",
            },
        ])
        .unwrap();
    let revision = store.data_revision().unwrap();
    assert_ne!(store.collection_revision("a").unwrap(), a);
    assert_eq!(store.collection_revision("a").unwrap(), revision);
    assert_eq!(store.collection_revision("b").unwrap(), revision);
    assert_eq!(store.collection_revision("c").unwrap(), c);

    drop(store);
    let reopened = RedbStore::open(&path).unwrap();
    assert_eq!(reopened.collection_revision("a").unwrap(), revision);
    assert_eq!(
        reopened.collection_revision("c").unwrap(),
        c,
        "reopen reset an untouched collection"
    );
}

#[test]
fn a_dropped_collection_falls_back_to_the_store_revision_and_a_recreated_one_gets_a_new_revision() {
    let dir = TempDir::new();
    let store = RedbStore::open(&dir.0.join("db.redb")).unwrap();
    with_collections(&store, &["a", "b"]);
    put_doc(&store, "a", "1");
    let before = store.collection_revision("a").unwrap();

    store
        .apply(&[StoreOp::DropCollection { name: "a" }])
        .unwrap();
    assert_eq!(
        store.collection_revision("a").unwrap(),
        store.data_revision().unwrap()
    );
    put_doc(&store, "b", "1");
    assert_eq!(
        store.collection_revision("a").unwrap(),
        store.data_revision().unwrap(),
        "an absent collection must not keep a revision that later writes leave unchanged"
    );

    with_collections(&store, &["a"]);
    let recreated = store.collection_revision("a").unwrap();
    assert_ne!(recreated, before);
    put_doc(&store, "b", "2");
    assert_eq!(store.collection_revision("a").unwrap(), recreated);
}

#[test]
fn a_commit_that_did_not_maintain_revisions_resets_every_collection_at_the_next_open() {
    let dir = TempDir::new();
    let path = dir.0.join("db.redb");
    let (a, b) = {
        let store = RedbStore::open(&path).unwrap();
        with_collections(&store, &["a", "b"]);
        put_doc(&store, "a", "1");
        (
            store.collection_revision("a").unwrap(),
            store.collection_revision("b").unwrap(),
        )
    };
    // What a binary without collection revisions does on a write: change a
    // document and the store-wide revision, nothing else.
    let foreign = Uuid::new_v4();
    {
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(DOCUMENTS)
            .unwrap()
            .insert("a\0changed", "{\"_key\":\"changed\"}")
            .unwrap();
        txn.open_table(IDENTITY)
            .unwrap()
            .insert("data_revision", foreign.to_string().as_str())
            .unwrap();
        txn.commit().unwrap();
    }
    let reopened = RedbStore::open(&path).unwrap();
    assert_eq!(reopened.collection_revision("a").unwrap(), foreign);
    assert_eq!(reopened.collection_revision("b").unwrap(), foreign);
    assert_ne!(foreign, a);
    assert_ne!(foreign, b);

    // Maintained again from here on.
    put_doc(&reopened, "b", "2");
    assert_eq!(reopened.collection_revision("a").unwrap(), foreign);
}

#[test]
fn a_store_from_before_collection_revisions_starts_every_collection_at_its_revision() {
    let dir = TempDir::new();
    let path = dir.0.join("db.redb");
    {
        let store = RedbStore::open(&path).unwrap();
        with_collections(&store, &["a"]);
    }
    {
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut identity = txn.open_table(IDENTITY).unwrap();
            identity.remove(COLLECTION_REVISIONS_THROUGH).unwrap();
            identity
                .remove(collection_revision_key("a").as_str())
                .unwrap();
        }
        txn.commit().unwrap();
    }
    let reopened = RedbStore::open(&path).unwrap();
    assert_eq!(
        reopened.collection_revision("a").unwrap(),
        reopened.data_revision().unwrap()
    );
    put_doc(&reopened, "other", "1");
    assert_ne!(
        reopened.collection_revision("a").unwrap(),
        reopened.data_revision().unwrap()
    );
}
