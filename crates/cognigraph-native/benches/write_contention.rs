//! Single-document write throughput and the latency of concurrent reads.
//!
//! Run: cargo bench -p cognigraph-native --bench write_contention
//! One thread creates documents one at a time in `w` (each a durable
//! commit); another reads documents of `r` in a loop meanwhile. Reports the
//! writer's throughput and the reader's latency distribution, for persistent
//! resident and paged stores, and the reader alone as a baseline.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

const WRITES: usize = 300;
const READ_KEYS: usize = 1_000;

fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p) as usize]
}

fn read_loop(backend: &NativeBackend, stop: &AtomicBool, at_least: usize) -> Vec<f64> {
    let mut samples = Vec::new();
    let mut i = 0usize;
    while !stop.load(Ordering::Relaxed) || samples.len() < at_least {
        let key = format!("r{}", i % READ_KEYS);
        let start = Instant::now();
        block(backend.get_document("r", &key)).unwrap().unwrap();
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        i += 1;
        if stop.load(Ordering::Relaxed) && samples.len() >= at_least {
            break;
        }
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    samples
}

fn main() {
    let dir = std::env::temp_dir().join(format!("cg-write-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (label, backend) in [
        (
            "resident",
            NativeBackend::open(dir.join("resident.redb")).unwrap(),
        ),
        (
            "paged",
            NativeBackend::open_with_modes(
                dir.join("paged.redb"),
                VectorMode::Sidecar,
                StorageMode::Paged,
                64 * 1024 * 1024,
            )
            .unwrap(),
        ),
    ] {
        let backend = Arc::new(backend);
        let docs: Vec<_> = (0..READ_KEYS)
            .map(|i| json!({"_key": format!("r{i}"), "text": format!("reader document {i}")}))
            .collect();
        block(backend.ensure_collection("r", CollectionType::Document)).unwrap();
        backend.bulk_insert("r", docs).unwrap();
        block(backend.create_document("w", json!({"_key": "first"}))).unwrap();

        let alone = {
            let stop = AtomicBool::new(true);
            read_loop(&backend, &stop, 20_000)
        };
        println!(
            "{label}: reads alone                 median {:>8.4} ms  p99 {:>8.4} ms  max {:>8.4} ms",
            percentile(&alone, 0.5),
            percentile(&alone, 0.99),
            percentile(&alone, 1.0)
        );

        let stop = Arc::new(AtomicBool::new(false));
        let reader = {
            let backend = backend.clone();
            let stop = stop.clone();
            std::thread::spawn(move || read_loop(&backend, &stop, 1))
        };
        let start = Instant::now();
        for i in 0..WRITES {
            block(backend.create_document("w", json!({"_key": format!("w{i}"), "n": i}))).unwrap();
        }
        let elapsed = start.elapsed().as_secs_f64();
        stop.store(true, Ordering::Relaxed);
        let during = reader.join().unwrap();
        println!(
            "{label}: {WRITES} single creates          {:>8.1} writes/s",
            WRITES as f64 / elapsed
        );
        println!(
            "{label}: reads during the writes     median {:>8.4} ms  p99 {:>8.4} ms  max {:>8.4} ms  ({} reads)",
            percentile(&during, 0.5),
            percentile(&during, 0.99),
            percentile(&during, 1.0),
            during.len()
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
