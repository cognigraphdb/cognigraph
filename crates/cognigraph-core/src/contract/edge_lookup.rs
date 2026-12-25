//! `get_edges` returns exactly the edges that touch a vertex in the asked
//! direction, whatever index a backend answers from.

use serde_json::{Value, json};

use crate::traits::GraphBackend;
use crate::types::{CollectionType, Direction};

async fn keys(backend: &dyn GraphBackend, rels: &str, vertex: &str, dir: Direction) -> Vec<String> {
    let edges = backend.get_edges(rels, vertex, dir).await.unwrap();
    let mut keys: Vec<String> = edges
        .iter()
        .map(|edge| edge["_key"].as_str().unwrap().to_string())
        .collect();
    let returned = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(
        keys.len(),
        returned,
        "{vertex} {dir:?}: an edge came back twice"
    );
    keys
}

fn edge(docs: &str, key: &str, from: &str, to: &str) -> Value {
    json!({
        "_key": key,
        "_from": format!("{docs}/{from}"),
        "_to": format!("{docs}/{to}"),
        "relation_type": "r",
    })
}

/// Outbound, inbound and any-direction lookups, a self-loop, a vertex with
/// no edges, and edges written or deleted after earlier lookups.
pub async fn edge_lookup_contract(backend: &dyn GraphBackend, prefix: &str) {
    let docs = format!("{prefix}_lookup_verts");
    let rels = format!("{prefix}_lookup_rels");
    backend.drop_collection(&rels).await.ok();
    backend.drop_collection(&docs).await.ok();
    backend
        .ensure_collection(&docs, CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection(&rels, CollectionType::Edge)
        .await
        .unwrap();
    for key in ["a", "b", "c", "d", "lonely"] {
        backend
            .create_document(&docs, json!({ "_key": key }))
            .await
            .unwrap();
    }
    for (key, from, to) in [
        ("e1", "a", "b"),
        ("e2", "b", "c"),
        ("e3", "a", "c"),
        ("e4", "b", "b"),
        ("e5", "c", "a"),
    ] {
        backend
            .create_edge(&rels, edge(&docs, key, from, to))
            .await
            .unwrap();
    }
    let v = |key: &str| format!("{docs}/{key}");

    assert_eq!(
        keys(backend, &rels, &v("a"), Direction::Outbound).await,
        ["e1", "e3"]
    );
    assert_eq!(
        keys(backend, &rels, &v("a"), Direction::Inbound).await,
        ["e5"]
    );
    assert_eq!(
        keys(backend, &rels, &v("a"), Direction::Any).await,
        ["e1", "e3", "e5"]
    );
    assert_eq!(
        keys(backend, &rels, &v("c"), Direction::Inbound).await,
        ["e2", "e3"]
    );

    // A self-loop is both outbound and inbound, and once in any direction.
    assert_eq!(
        keys(backend, &rels, &v("b"), Direction::Outbound).await,
        ["e2", "e4"]
    );
    assert_eq!(
        keys(backend, &rels, &v("b"), Direction::Inbound).await,
        ["e1", "e4"]
    );
    assert_eq!(
        keys(backend, &rels, &v("b"), Direction::Any).await,
        ["e1", "e2", "e4"]
    );

    for dir in [Direction::Outbound, Direction::Inbound, Direction::Any] {
        assert!(keys(backend, &rels, &v("lonely"), dir).await.is_empty());
        assert!(keys(backend, &rels, &v("absent"), dir).await.is_empty());
    }

    // Writes after a lookup are visible to the next one.
    backend
        .create_edge(&rels, edge(&docs, "e6", "a", "d"))
        .await
        .unwrap();
    assert_eq!(
        keys(backend, &rels, &v("a"), Direction::Outbound).await,
        ["e1", "e3", "e6"]
    );
    assert_eq!(
        keys(backend, &rels, &v("d"), Direction::Inbound).await,
        ["e6"]
    );
    assert!(backend.delete_document(&rels, "e1").await.unwrap());
    assert_eq!(
        keys(backend, &rels, &v("a"), Direction::Outbound).await,
        ["e3", "e6"]
    );
    assert_eq!(
        keys(backend, &rels, &v("b"), Direction::Inbound).await,
        ["e4"]
    );

    // A returned edge is the whole stored document.
    let full = backend
        .get_edges(&rels, &v("d"), Direction::Inbound)
        .await
        .unwrap();
    assert_eq!(full[0]["relation_type"], json!("r"));
    assert_eq!(full[0]["_from"], json!(v("a")));

    assert!(
        backend
            .get_edges(&format!("{prefix}_lookup_missing"), &v("a"), Direction::Any)
            .await
            .is_err(),
        "a missing edge collection is an error, not an empty result"
    );

    backend.drop_collection(&rels).await.unwrap();
    backend.drop_collection(&docs).await.unwrap();
}

/// `edge_keys` finds the edges between two vertices in one relation, in key
/// order, and `upsert_edge` changes the first of them.
pub async fn edge_keys_contract(backend: &dyn GraphBackend, prefix: &str) {
    let docs = format!("{prefix}_joined_verts");
    let rels = format!("{prefix}_joined_rels");
    backend.drop_collection(&rels).await.ok();
    backend
        .ensure_collection(&rels, CollectionType::Edge)
        .await
        .unwrap();
    // `hub` has many edges out and `a` many in, so either list can be the
    // shorter one.
    for (key, from, to, relation) in [
        ("k9", "hub", "a", "r"),
        ("k1", "hub", "a", "r"),
        ("k0", "hub", "a", "s"),
        ("k2", "a", "hub", "r"),
        ("k3", "hub", "b", "r"),
        ("k4", "hub", "c", "r"),
        ("k5", "b", "a", "r"),
        ("k6", "c", "a", "r"),
        ("k7", "hub", "hub", "r"),
    ] {
        let mut edge = edge(&docs, key, from, to);
        edge["relation_type"] = json!(relation);
        backend.create_edge(&rels, edge).await.unwrap();
    }
    let v = |key: &str| format!("{docs}/{key}");
    for (from, to, relation, expected) in [
        ("hub", "a", "r", vec!["k1", "k9"]),
        ("hub", "a", "s", vec!["k0"]),
        ("a", "hub", "r", vec!["k2"]),
        ("b", "a", "r", vec!["k5"]),
        ("hub", "hub", "r", vec!["k7"]),
        ("a", "b", "r", vec![]),
        ("hub", "a", "t", vec![]),
        ("hub", "a", "", vec![]),
        ("absent", "a", "r", vec![]),
        ("hub", "absent", "r", vec![]),
    ] {
        let found = backend.edge_keys(&rels, &v(from), &v(to), relation).await;
        assert_eq!(found.unwrap(), expected, "{from} {to} {relation}");
    }

    // An edge that had its relation removed has the empty one.
    let bare = json!({ "_from": v("b"), "_to": v("c") });
    let created = backend.create_edge(&rels, bare.clone()).await;
    let key = created.unwrap().key;
    backend.replace_document(&rels, &key, bare).await.unwrap();
    let found = backend.edge_keys(&rels, &v("b"), &v("c"), "").await;
    assert_eq!(found.unwrap(), [key]);

    let (from, to) = (v("hub"), v("a"));
    let upserted = backend.upsert_edge(&rels, &from, &to, "r", json!({ "n": 1 }));
    assert_eq!(upserted.await.unwrap()["_key"], json!("k1"));
    backend.delete_document(&rels, "k1").await.unwrap();
    let found = backend.edge_keys(&rels, &from, &to, "r").await;
    assert_eq!(found.unwrap(), ["k9"]);

    let missing = format!("{prefix}_joined_missing");
    assert!(backend.edge_keys(&missing, &from, &to, "r").await.is_err());
    backend.drop_collection(&rels).await.unwrap();
}
