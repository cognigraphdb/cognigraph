//! A document on many traversal paths is materialised once and shared by
//! the paths, in memory and in paged mode: along a shared prefix and where
//! two paths meet at one vertex.

use std::sync::Arc;

use cognigraph_core::{Direction, EdgeSource, GraphBackend, TraversalOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

fn opts() -> TraversalOpts {
    TraversalOpts {
        max_depth: 3,
        min_depth: 1,
        edges: vec![EdgeSource::new("links", Direction::Outbound)],
        min_confidence: None,
        path_decay: 1.0,
        unique_vertices: Default::default(),
        target: None,
    }
}

/// A chain `a -> b -> c` with a fan-out at `c`: the vertices and edges every
/// path shares are one document each, not one copy per path.
async fn shares_documents(backend: &NativeBackend, mode: &str) {
    for key in ["a", "b", "c", "d", "e"] {
        backend
            .create_document("v", json!({"_key": key, "payload": [1, 2, 3]}))
            .await
            .unwrap();
    }
    for (from, to) in [("a", "b"), ("b", "c"), ("c", "d"), ("c", "e")] {
        backend
            .create_edge(
                "links",
                json!({"_key": format!("{from}{to}"), "_from": format!("v/{from}"), "_to": format!("v/{to}")}),
            )
            .await
            .unwrap();
    }
    let paths = backend.traverse("v/a", &opts()).await.unwrap();
    let ids: Vec<_> = paths
        .iter()
        .map(|path| path.vertices.last().unwrap()["_key"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["b", "c", "d", "e"], "{mode}");
    let (to_d, to_e) = (&paths[2], &paths[3]);
    for position in 0..3 {
        assert!(
            Arc::ptr_eq(&to_d.vertices[position], &to_e.vertices[position]),
            "{mode}: vertex {position} is shared"
        );
        assert!(
            Arc::ptr_eq(&paths[1].vertices[position], &to_d.vertices[position]),
            "{mode}: vertex {position} is shared with the shorter path"
        );
    }
    for position in 0..2 {
        assert!(
            Arc::ptr_eq(&to_d.edges[position], &to_e.edges[position]),
            "{mode}: edge {position} is shared"
        );
    }
}

#[tokio::test]
async fn in_memory_paths_share_their_documents() {
    shares_documents(&NativeBackend::new(), "in memory").await;
}

#[tokio::test]
async fn paged_paths_share_their_documents() {
    let dir = std::env::temp_dir().join(format!(
        "cognigraph-traversal-sharing-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let backend = NativeBackend::open_with_modes(
        dir.join("data.redb"),
        VectorMode::Sidecar,
        StorageMode::Paged,
        8 << 20,
    )
    .unwrap();
    shares_documents(&backend, "paged").await;
    drop(backend);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A diamond `p -> q -> s`, `p -> r -> s`: the two paths reach `s` through
/// different vertices and still share its one document.
async fn diamond_shares_the_meeting_vertex(backend: &NativeBackend, mode: &str) {
    for key in ["p", "q", "r", "s"] {
        backend
            .create_document("v", json!({"_key": key, "payload": [4, 5, 6]}))
            .await
            .unwrap();
    }
    for (from, to) in [("p", "q"), ("p", "r"), ("q", "s"), ("r", "s")] {
        backend
            .create_edge(
                "links",
                json!({"_key": format!("{from}{to}"), "_from": format!("v/{from}"), "_to": format!("v/{to}")}),
            )
            .await
            .unwrap();
    }
    let paths = backend.traverse("v/p", &opts()).await.unwrap();
    let to_s: Vec<_> = paths
        .iter()
        .filter(|path| path.vertices.last().unwrap()["_key"] == "s")
        .collect();
    assert_eq!(to_s.len(), 2, "{mode}");
    assert!(
        Arc::ptr_eq(&to_s[0].vertices[2], &to_s[1].vertices[2]),
        "{mode}: the meeting vertex is one document"
    );
}

#[tokio::test]
async fn in_memory_diamond_shares_the_meeting_vertex() {
    diamond_shares_the_meeting_vertex(&NativeBackend::new(), "in memory").await;
}

#[tokio::test]
async fn paged_diamond_shares_the_meeting_vertex() {
    let dir = std::env::temp_dir().join(format!(
        "cognigraph-traversal-diamond-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let backend = NativeBackend::open_with_modes(
        dir.join("data.redb"),
        VectorMode::Sidecar,
        StorageMode::Paged,
        8 << 20,
    )
    .unwrap();
    diamond_shares_the_meeting_vertex(&backend, "paged").await;
    drop(backend);
    let _ = std::fs::remove_dir_all(&dir);
}

/// These paths and their ordering are also produced by the row-based
/// walker. Include a self-loop, a rejected edge, a reverse step and a tie
/// at the threshold. Compare complete documents after reopening.
#[tokio::test]
async fn filtered_evidence_survives_reopen_in_both_modes() {
    for mode in [StorageMode::Paged, StorageMode::Resident] {
        let dir = std::env::temp_dir().join(format!("cg-evidence-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let open = || {
            NativeBackend::open_with_modes(dir.join("db.redb"), VectorMode::Sidecar, mode, 4096)
                .unwrap()
        };
        let db = open();
        for key in ["a", "b", "c", "d"] {
            db.create_document("v", json!({"_key":key,"detail":[key]}))
                .await
                .unwrap();
        }
        for (from, to, c) in [
            ("a", "b", 0.5),
            ("a", "a", 1.),
            ("b", "d", 0.75),
            ("c", "a", 1.),
            ("a", "d", 0.25),
        ] {
            db.create_edge("links",json!({"_key":format!("{from}{to}"),"_from":format!("v/{from}"),"_to":format!("v/{to}"),"confidence":c,"proof":[from,to]})).await.unwrap();
        }
        let options = TraversalOpts {
            edges: vec![EdgeSource::new("links", Direction::Any)],
            min_confidence: Some(0.5),
            path_decay: 0.5,
            unique_vertices: Default::default(),
            ..opts()
        };
        let paths = db.traverse("v/a", &options).await.unwrap();
        assert_eq!(paths.len(), 3);
        for (path, (end, keys, score)) in paths.iter().zip([
            ("b", vec!["ab"], 0.25),
            ("c", vec!["ca"], 0.5),
            ("d", vec!["ab", "bd"], 0.09375),
        ]) {
            assert_eq!(path.vertices.last().unwrap()["_key"], end);
            assert_eq!(path.score, score);
            assert_eq!(path.edges.len(), keys.len());
            for (edge, key) in path.edges.iter().zip(keys) {
                assert_eq!(edge["_key"], key);
                assert_eq!(edge["proof"], json!([&key[..1], &key[1..]]));
            }
        }
        drop(db);
        let reopened = open();
        let actual = reopened.traverse("v/a", &options).await.unwrap();
        assert_eq!(
            serde_json::to_value(paths).unwrap(),
            serde_json::to_value(actual).unwrap()
        );
        drop(reopened);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
