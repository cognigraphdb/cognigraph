//! A batch leaves an edge as the single calls do, in every storage mode.

use cognigraph_core::{BatchOp, CogniGraphError, CollectionType, Direction, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

/// A folder that is removed with it.
struct Folder(std::path::PathBuf);

impl Folder {
    fn new() -> Self {
        let name = format!("cognigraph-native-batch-edges-{}", uuid::Uuid::new_v4());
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

/// A store of each kind, and the folder that it is in.
fn stores() -> Vec<(&'static str, NativeBackend, Folder)> {
    let open = |vectors, storage| {
        let folder = Folder::new();
        let path = folder.0.join("store.redb");
        let store = NativeBackend::open_with_modes(path, vectors, storage, 4096).unwrap();
        (store, folder)
    };
    let (embedded, first) = open(VectorMode::Embedded, StorageMode::Resident);
    let (sidecar, second) = open(VectorMode::Sidecar, StorageMode::Resident);
    let (paged, third) = open(VectorMode::Sidecar, StorageMode::Paged);
    let memory = (NativeBackend::new(), Folder::new());
    vec![
        ("memory", memory.0, memory.1),
        ("resident, embedded", embedded, first),
        ("resident, sidecar", sidecar, second),
        ("paged, sidecar", paged, third),
    ]
}

fn collection() -> String {
    "links".into()
}

/// Everything but what differs from one call to the next.
fn timeless(mut edge: Value) -> Value {
    for time in ["created_at", "updated_at"] {
        if let Some(time) = edge.get_mut(time) {
            assert!(time.is_string());
            *time = json!("some time");
        }
    }
    edge.as_object_mut().unwrap().remove("_key");
    edge.as_object_mut().unwrap().remove("_id");
    edge
}

/// An edge that lost its relation and its confidence, as a replacement leaves
/// it, does not get them back from a batch that changes something else.
#[tokio::test]
async fn a_changed_edge_is_the_same_as_after_a_single_call() {
    for (mode, store, _folder) in stores() {
        let ends = json!({ "_from": "docs/a", "_to": "docs/b" });
        for key in ["single", "batch"] {
            let mut edge = ends.clone();
            edge["_key"] = json!(key);
            store.create_edge("links", edge).await.unwrap();
            let replaced = store.replace_document("links", key, ends.clone());
            replaced.await.unwrap();
        }
        let stored = async |key: &str| {
            let edge = store.get_document("links", key).await.unwrap();
            timeless(edge.unwrap())
        };
        let key = || "batch".to_string();
        let merge = json!({ "note": "x" });
        let replacement = json!({ "_from": "docs/b", "_to": "docs/c", "note": "y" });
        let upsert = json!({ "_key": "batch", "note": "z" });
        for (name, op) in [
            (
                "update",
                BatchOp::Update {
                    collection: collection(),
                    key: key(),
                    merge: merge.clone(),
                },
            ),
            (
                "replace",
                BatchOp::Replace {
                    collection: collection(),
                    key: key(),
                    doc: replacement.clone(),
                },
            ),
            (
                "upsert",
                BatchOp::Upsert {
                    collection: collection(),
                    doc: upsert,
                },
            ),
        ] {
            let single = match name {
                "update" => {
                    store
                        .update_document("links", "single", merge.clone())
                        .await
                }
                "replace" => {
                    let doc = replacement.clone();
                    store.replace_document("links", "single", doc).await
                }
                _ => {
                    let merge = json!({ "note": "z" });
                    store.update_document("links", "single", merge).await
                }
            };
            let answered = store.execute_batch(vec![op]).await.unwrap().remove(0);
            assert_eq!(
                timeless(answered),
                timeless(single.unwrap()),
                "{mode}: {name}"
            );
            assert_eq!(
                stored("batch").await,
                stored("single").await,
                "{mode}: {name}"
            );
        }
        let edges = store.get_edges("links", "docs/b", Direction::Outbound);
        assert_eq!(edges.await.unwrap().len(), 2, "{mode}");
    }
}

/// The edge of an `upsert_edge` in a batch: created with its collection, put
/// in the place of the one there, and found by its vertices afterwards.
#[tokio::test]
async fn an_edge_that_is_put_is_the_one_of_an_upsert() {
    for (mode, store, _folder) in stores() {
        let put = |collection: &str, to: &str, more: Value| {
            let mut doc = json!({
                "_key": "e", "_from": "docs/a", "_to": to, "relation_type": "r", "n": more,
            });
            if doc["n"].is_null() {
                doc.as_object_mut().unwrap().remove("n");
            }
            let collection = collection.into();
            store.execute_batch(vec![BatchOp::PutEdge { collection, doc }])
        };
        put("links", "docs/b", json!(1)).await.unwrap();
        let kinds = store.list_collections().await.unwrap();
        assert_eq!(kinds[0].collection_type, "edge", "{mode}");
        let upserted = store.upsert_edge("other", "docs/a", "docs/b", "r", json!({ "n": 1 }));
        let upserted = timeless(upserted.await.unwrap());
        let stored = store.get_document("links", "e").await.unwrap().unwrap();
        assert_eq!(timeless(stored), upserted, "{mode}");

        // It replaces the whole edge, also where that leads.
        put("links", "docs/c", Value::Null).await.unwrap();
        let stored = store.get_document("links", "e").await.unwrap().unwrap();
        assert_eq!(stored.get("n"), None, "{mode}");
        for (to, keys) in [("docs/b", vec![]), ("docs/c", vec!["e"])] {
            let found = store.edge_keys("links", "docs/a", to, "r").await.unwrap();
            assert_eq!(found, keys, "{mode}: {to}");
        }

        store
            .ensure_collection("notes", CollectionType::Document)
            .await
            .unwrap();
        for refused in [
            put("notes", "docs/b", Value::Null).await,
            // The first operation decides what kind of collection is created.
            store
                .execute_batch(vec![
                    BatchOp::Insert {
                        collection: "new".into(),
                        doc: json!({}),
                    },
                    BatchOp::PutEdge {
                        collection: "new".into(),
                        doc: json!({ "_from": "docs/a", "_to": "docs/b" }),
                    },
                ])
                .await,
        ] {
            assert!(
                matches!(refused, Err(CogniGraphError::ValidationError(_))),
                "{mode}: {refused:?}"
            );
        }
        let names = store.list_collections().await.unwrap();
        assert!(names.iter().all(|info| info.name != "new"), "{mode}");
    }
}

/// Only the process itself can put an edge: a client's batch does not parse.
#[test]
fn a_client_cannot_put_an_edge() {
    let sent = json!({ "op": "put_edge", "collection": "links", "doc": {} });
    let error = serde_json::from_value::<BatchOp>(sent).unwrap_err();
    assert!(error.to_string().contains("unknown variant"), "{error}");
}
