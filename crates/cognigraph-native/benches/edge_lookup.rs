//! Edge lookup latency against the edge collection's size, at a fixed degree,
//! and edge ranking cost for a retrieval trace.
//!
//! Run: cargo bench -p cognigraph-native --bench edge_lookup
//! The probed vertex has the same eight outbound and eight inbound edges at
//! every collection size; the other edges form a chain that never touches it.
//! In-memory, persistent resident and persistent paged backends (with the
//! document cache that the bulk load fills, and without a cache).
//! Deterministic dataset so runs are comparable.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use cognigraph_core::graph_ranking::{EdgeSelectOpts, GraphEdge, select_graph_edges};
use cognigraph_core::{CollectionType, Direction, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

const SIZES: [usize; 2] = [10_000, 100_000];
const DEGREE: usize = 8;
const ITERS: usize = 50;

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{name:<56} median {:>9.4} ms   p90 {:>9.4} ms",
        samples[samples.len() / 2],
        samples[(samples.len() * 9) / 10]
    );
}

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("cg-edge-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for size in SIZES {
        for (label, backend) in [
            ("memory", NativeBackend::new()),
            (
                "resident",
                NativeBackend::open(dir.join(format!("resident-{size}.redb"))).unwrap(),
            ),
            (
                "paged",
                NativeBackend::open_with_modes(
                    dir.join(format!("paged-{size}.redb")),
                    VectorMode::Sidecar,
                    StorageMode::Paged,
                    64 * 1024 * 1024,
                )
                .unwrap(),
            ),
            (
                // No document cache: every candidate is read from redb, so
                // the lookup is measured apart from the cache's own cost.
                "paged-uncached",
                NativeBackend::open_with_modes(
                    dir.join(format!("paged-uncached-{size}.redb")),
                    VectorMode::Sidecar,
                    StorageMode::Paged,
                    0,
                )
                .unwrap(),
            ),
        ] {
            seed(&rt, &backend, size);
            for (name, dir) in [
                ("outbound", Direction::Outbound),
                ("inbound", Direction::Inbound),
                ("any", Direction::Any),
            ] {
                let lookup = || {
                    let edges = rt
                        .block_on(backend.get_edges("rels", "v/hub", dir))
                        .unwrap();
                    assert!(edges.len() >= DEGREE);
                };
                lookup();
                let samples = (0..ITERS)
                    .map(|_| {
                        let start = Instant::now();
                        lookup();
                        start.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                report(&format!("{label} {size} edges: get_edges {name}"), samples);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    rank();
}

fn seed(rt: &tokio::runtime::Runtime, backend: &NativeBackend, size: usize) {
    rt.block_on(backend.ensure_collection("rels", CollectionType::Edge))
        .unwrap();
    let mut edges: Vec<_> = (0..size - 2 * DEGREE)
        .map(|i| {
            json!({"_key": format!("c{i:07}"), "_from": format!("v/n{i}"),
                   "_to": format!("v/n{}", i + 1), "relation_type": "NEXT"})
        })
        .collect();
    for i in 0..DEGREE {
        edges.push(json!({"_key": format!("o{i}"), "_from": "v/hub",
                          "_to": format!("v/n{}", i * 97), "relation_type": "OUT"}));
        edges.push(
            json!({"_key": format!("i{i}"), "_from": format!("v/n{}", i * 89),
                          "_to": "v/hub", "relation_type": "IN"}),
        );
    }
    backend.bulk_insert("rels", edges).unwrap();
}

/// A graph-augmented answer ranks every edge of every path of every seed.
fn rank() {
    let relations = ["MENTIONS", "CO_OCCURS_WITH", "TREATS", "causes", "Part_Of"];
    let edges: Vec<GraphEdge> = (0..20_000)
        .map(|i| GraphEdge {
            source: format!("Entity{}", i % 701),
            relation: relations[i % relations.len()].to_string(),
            target: format!("Entity{}", (i * 31) % 911),
            evidence_chunk_id: if i % 3 == 0 {
                String::new()
            } else {
                format!("chunk{}", i % 50)
            },
        })
        .collect();
    let seeds: HashSet<String> = (0..20).map(|i| format!("Entity{i}")).collect();
    let boosts: HashMap<String, f64> = [("TREATS".to_string(), 5.0)].into();
    let opts = EdgeSelectOpts::default();
    let samples = (0..ITERS)
        .map(|_| {
            let start = Instant::now();
            let picked = select_graph_edges(&edges, &seeds, &boosts, &opts);
            assert_eq!(picked.len(), opts.limit);
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    report("select_graph_edges over 20000 edges", samples);
}
