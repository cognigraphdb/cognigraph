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
