//! Search latency on one collection while another collection is written.
//!
//! Run: cargo bench -p cognigraph-native --bench churn
//! Each sample writes one document to `other` and then runs one search on
//! `documents`; the baseline runs the same searches with no writes. In-memory
//! and persistent (redb, resident, embedded vectors) backends. Deterministic
//! dataset so runs are comparable.

use std::time::Instant;

use cognigraph_core::{CollectionType, GraphBackend, TraversalOpts, VectorSearchOpts};
use cognigraph_native::NativeBackend;
use serde_json::json;

const DOCS: usize = 10_000;
const DIM: usize = 128;
const ITERS: usize = 30;

struct Lcg(u64);
impl Lcg {
    fn next_f64(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
    }
}

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{name:<52} median {:>9.3} ms   p90 {:>9.3} ms",
        samples[ITERS / 2],
        samples[(ITERS * 9) / 10]
    );
}

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("cg-churn-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (label, backend) in [
        ("memory", NativeBackend::new()),
        (
            "persistent",
            NativeBackend::open(dir.join("db.redb")).unwrap(),
        ),
    ] {
        seed(&rt, &backend);
        let query: Vec<f64> = {
            let mut rng = Lcg(7);
            (0..DIM).map(|_| rng.next_f64()).collect()
        };
        let vector_opts: VectorSearchOpts =
            serde_json::from_value(json!({"threshold": null, "limit": 10})).unwrap();
        let traversal_opts: TraversalOpts = serde_json::from_value(
            json!({"edges": [{"collection": "relationships"}], "max_depth": 2}),
        )
        .unwrap();
        let fields = vec!["content".to_string()];
        let mut written = 0usize;
        for churn in [false, true] {
            let mut run = |name: &str, search: &mut dyn FnMut()| {
                search();
                let samples = (0..ITERS)
                    .map(|_| {
                        if churn {
                            written += 1;
                            rt.block_on(backend.create_document(
                                "other",
                                json!({"_key": format!("o{written}"), "content": "unrelated"}),
                            ))
                            .unwrap();
                        }
                        let start = Instant::now();
                        search();
                        start.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                let mode = if churn {
                    "writes to other"
                } else {
                    "no writes"
                };
                report(&format!("{label}: {name} ({mode})"), samples);
            };
            run("vector top-10", &mut || {
                rt.block_on(backend.vector_search("documents", &query, &vector_opts))
                    .unwrap();
            });
            run("text BM25 top-10", &mut || {
                rt.block_on(backend.text_search("documents", "graph", &fields, 10))
                    .unwrap();
            });
            run("traverse depth 2", &mut || {
                rt.block_on(backend.traverse("documents/d10", &traversal_opts))
                    .unwrap();
            });
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn seed(rt: &tokio::runtime::Runtime, backend: &NativeBackend) {
    rt.block_on(async {
        backend
            .ensure_collection("documents", CollectionType::Document)
            .await
            .unwrap();
        backend
            .ensure_collection("relationships", CollectionType::Edge)
            .await
            .unwrap();
        backend
            .ensure_collection("other", CollectionType::Document)
            .await
            .unwrap();
    });
    let mut rng = Lcg(42);
    let words = [
        "graph",
        "vector",
        "rust",
        "search",
        "knowledge",
        "engine",
        "fast",
        "data",
    ];
    let docs: Vec<_> = (0..DOCS)
        .map(|i| {
            let embedding: Vec<f64> = (0..DIM).map(|_| rng.next_f64()).collect();
            json!({
                "_key": format!("d{i}"),
                "content": format!("{} {} document number {i}", words[i % 8], words[(i / 3) % 8]),
                "embedding": embedding
            })
        })
        .collect();
    backend.bulk_insert("documents", docs).unwrap();
    let edges: Vec<_> = (0..DOCS - 1)
        .map(
            |i| json!({"_key": format!("e{i}"), "_from": format!("documents/d{i}"), "_to": format!("documents/d{}", i + 1)}),
        )
        .collect();
    backend.bulk_insert("relationships", edges).unwrap();
}
