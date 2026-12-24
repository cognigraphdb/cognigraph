//! `get_edges` answers from the adjacency index: it costs the vertex's
//! degree, not the edge collection's size, and returns edges in key order.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cognigraph_core::{CollectionType, Direction, GraphBackend};
use serde_json::json;
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-edge-lookup-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

/// Every storage mode: memory, persistent resident, persistent paged.
fn backends(dir: &TempDir) -> Vec<(&'static str, NativeBackend)> {
    vec![
        ("memory", NativeBackend::new()),
        (
            "resident",
            NativeBackend::open(dir.0.join("resident.redb")).unwrap(),
        ),
        (
            "paged",
            NativeBackend::open_with_modes(
                dir.0.join("paged.redb"),
                VectorMode::Sidecar,
                StorageMode::Paged,
                1024 * 1024,
            )
            .unwrap(),
        ),
    ]
}

fn seed(backend: &NativeBackend) {
    block(backend.ensure_collection("rels", CollectionType::Edge)).unwrap();
    // Keys deliberately out of insertion order, so key order is observable.
    for (key, from, to) in [
        ("k9", "v/a", "v/b"),
        ("k1", "v/a", "v/c"),
        ("k5", "v/c", "v/a"),
        ("k3", "v/b", "v/c"),
    ] {
        block(backend.create_edge(
            "rels",
            json!({"_key": key, "_from": from, "_to": to, "relation_type": "r"}),
        ))
        .unwrap();
    }
}

fn keys(backend: &NativeBackend, vertex: &str, dir: Direction) -> Vec<String> {
    block(backend.get_edges("rels", vertex, dir))
        .unwrap()
        .iter()
        .map(|edge| edge["_key"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn edge_lookups_use_the_adjacency_index_that_writes_keep_current() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        seed(&backend);
        let builds = || backend.adjacency_builds.load(Ordering::SeqCst);
        assert_eq!(builds(), 0, "{mode}");

        assert_eq!(
            keys(&backend, "v/a", Direction::Outbound),
            ["k1", "k9"],
            "{mode}"
        );
        assert_eq!(builds(), 1, "{mode}: the first lookup builds the index");
        assert_eq!(
            keys(&backend, "v/c", Direction::Inbound),
            ["k1", "k3"],
            "{mode}"
        );
        assert_eq!(
            keys(&backend, "v/a", Direction::Any),
            ["k1", "k5", "k9"],
            "{mode}"
        );
        assert_eq!(builds(), 1, "{mode}: later lookups reuse it");

        block(backend.create_edge(
            "rels",
            json!({"_key": "k0", "_from": "v/a", "_to": "v/a", "relation_type": "r"}),
        ))
        .unwrap();
        assert_eq!(
            keys(&backend, "v/a", Direction::Any),
            ["k0", "k1", "k5", "k9"],
            "{mode}: a self-loop written after the build appears once"
        );
        assert_eq!(builds(), 1, "{mode}: a write costs no rebuild");
    }
}

#[test]
fn an_edge_updated_to_another_endpoint_moves_between_lookups() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        seed(&backend);
        assert_eq!(keys(&backend, "v/b", Direction::Inbound), ["k9"], "{mode}");
        block(backend.update_document("rels", "k9", json!({"_to": "v/c"}))).unwrap();
        assert!(
            keys(&backend, "v/b", Direction::Inbound).is_empty(),
            "{mode}: the old endpoint no longer lists the edge"
        );
        assert_eq!(
            keys(&backend, "v/c", Direction::Inbound),
            ["k1", "k3", "k9"],
            "{mode}"
        );
    }
}
