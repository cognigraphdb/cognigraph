//! Latency of the CGQL tail over whole collections: `SORT … LIMIT 10` over
//! full documents, an aggregate-only `COLLECT`, and the same query under a
//! source-row cap smaller than the collection, at two collection sizes.
//!
//! Run: cargo bench -p cognigraph-native --bench tail_costs
//! In-memory backend, deterministic dataset so runs compare; each line is
//! the median and p90 of whole-query latency.

use std::collections::HashMap;
use std::time::Instant;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{ExecutionBudget, QueryMode, parse_and_execute_backend_with_options};
use serde_json::{Value, json};

const SIZES: [usize; 2] = [10_000, 100_000];
const ITERS: usize = 9;

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{name:<58} median {:>9.3} ms   p90 {:>9.3} ms",
        samples[samples.len() / 2],
        samples[(samples.len() * 9) / 10]
    );
}

fn measure(
    rt: &tokio::runtime::Runtime,
    backend: &NativeBackend,
    name: &str,
    query: &str,
    budget: ExecutionBudget,
) {
    let mut samples = Vec::with_capacity(ITERS);
    let mut outcome = String::new();
    for _ in 0..ITERS {
        let start = Instant::now();
        let result = rt.block_on(parse_and_execute_backend_with_options(
            query,
            backend,
            &HashMap::new(),
            QueryMode::ReadOnly,
            budget,
        ));
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        outcome = match result {
            Ok(rows) => format!("{} rows", rows.len()),
            Err(err) => format!("error: {err}"),
        };
    }
    report(&format!("{name} ({outcome})"), samples);
}

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for size in SIZES {
        let backend = NativeBackend::new();
        rt.block_on(backend.ensure_collection("events", CollectionType::Document))
            .unwrap();
        let docs: Vec<Value> = (0..size)
            .map(|i| {
                json!({"_key": format!("e{i:07}"), "created": (i * 7919) % 1_000_003,
                       "kind": format!("k{}", i % 20), "amount": (i % 97) as f64 / 4.0,
                       "body": "x".repeat(300)})
            })
            .collect();
        backend.bulk_insert("events", docs).unwrap();
        measure(
            &rt,
            &backend,
            &format!("{size}: SORT created DESC LIMIT 10 RETURN d"),
            "FOR d IN events SORT d.created DESC LIMIT 10 RETURN d",
            ExecutionBudget::default(),
        );
        measure(
            &rt,
            &backend,
            &format!("{size}: COLLECT kind AGGREGATE SUM, AVG, MAX"),
            "FOR d IN events COLLECT k = d.kind \
             AGGREGATE s = SUM(d.amount), a = AVG(d.amount), m = MAX(d.created) \
             RETURN [k, s, a, m]",
            ExecutionBudget::default(),
        );
        measure(
            &rt,
            &backend,
            &format!("{size}: scan refused by a 1,000 source-row cap"),
            "FOR d IN events RETURN d._key",
            ExecutionBudget {
                max_source_rows: Some(1_000),
                ..ExecutionBudget::default()
            },
        );
    }
}
