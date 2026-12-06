//! What a two-`FOR` join costs when the outer or the inner documents are
//! large. Every row the inner `FOR` produces carries the outer row's
//! variables and one inner document, so the time and memory of building
//! them depends on how those values are held.
//!
//! Run: cargo bench -p cognigraph-native --bench join_copies
//! Deterministic dataset so runs compare; each line is the median and p90
//! of whole-query latency, with no budget, followed by the smallest memory
//! budget (to the kilobyte) the query passes under.

use std::collections::HashMap;
use std::time::Instant;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{ExecutionBudget, QueryMode, parse_and_execute_backend_with_options};
use serde_json::{Value, json};

const OUTER: usize = 200;
const INNER: usize = 2_000;
const KEYS: usize = 20;
const ITERS: usize = 9;

fn report(name: &str, mut samples: Vec<f64>, budget: u64) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{name:<64} median {:>9.3} ms   p90 {:>9.3} ms   budget {:>8} KiB",
        samples[samples.len() / 2],
        samples[(samples.len() * 9) / 10],
        budget / 1024
    );
}

fn run(
    rt: &tokio::runtime::Runtime,
    backend: &NativeBackend,
    query: &str,
    budget: ExecutionBudget,
) -> Option<usize> {
    rt.block_on(parse_and_execute_backend_with_options(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadOnly,
        budget,
    ))
    .ok()
    .map(|rows| rows.len())
}

fn memory(max: u64) -> ExecutionBudget {
    ExecutionBudget {
        max_memory_bytes: Some(max),
        ..ExecutionBudget::unlimited()
    }
}

/// The smallest memory budget, to the kilobyte, under which `query` passes.
fn smallest_budget(rt: &tokio::runtime::Runtime, backend: &NativeBackend, query: &str) -> u64 {
    let (mut refused, mut accepted) = (0u64, 1u64 << 36);
    while accepted - refused > 1_024 {
        let middle = refused + (accepted - refused) / 2;
        if run(rt, backend, query, memory(middle)).is_some() {
            accepted = middle;
        } else {
            refused = middle;
        }
    }
    accepted
}

fn measure(rt: &tokio::runtime::Runtime, backend: &NativeBackend, name: &str, query: &str) {
    let mut samples = Vec::with_capacity(ITERS);
    let mut rows = 0;
    for _ in 0..ITERS {
        let start = Instant::now();
        rows = run(rt, backend, query, ExecutionBudget::unlimited()).expect("query runs");
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let budget = smallest_budget(rt, backend, query);
    report(&format!("{name} ({rows} rows)"), samples, budget);
}

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for (outer_pad, inner_pad) in [(0_usize, 0_usize), (8_192, 0), (0, 8_192)] {
        let backend = NativeBackend::new();
        for name in ["a", "d", "an", "dn"] {
            rt.block_on(backend.ensure_collection(name, CollectionType::Document))
                .unwrap();
        }
        let outer_padding = "p".repeat(outer_pad);
        let inner_padding = "p".repeat(inner_pad);
        let outer = |numeric: bool| -> Vec<Value> {
            (0..OUTER)
                .map(|n| {
                    let k = if numeric {
                        json!(n % KEYS)
                    } else {
                        json!(format!("k{}", n % KEYS))
                    };
                    json!({"_key": format!("a{n}"), "k": k, "pad": outer_padding})
                })
                .collect()
        };
        let inner = |numeric: bool, count: usize| -> Vec<Value> {
            (0..count)
                .map(|n| {
                    let k = if numeric {
                        json!(n % KEYS)
                    } else {
                        json!(format!("k{}", n % KEYS))
                    };
                    json!({"_key": format!("d{n}"), "k": k, "pad": inner_padding})
                })
                .collect()
        };
        backend.bulk_insert("a", outer(false)).unwrap();
        backend.bulk_insert("d", inner(false, INNER)).unwrap();
        backend.bulk_insert("an", outer(true)).unwrap();
        // The numeric key cannot use the join index, so every outer row
        // expands against every inner row; a smaller inner side keeps the
        // cross product to the same order as the indexed join.
        backend.bulk_insert("dn", inner(true, INNER / 10)).unwrap();

        measure(
            &rt,
            &backend,
            &format!("indexed join, pad outer {outer_pad} B inner {inner_pad} B"),
            "FOR a IN a FOR b IN d FILTER a.k == b.k RETURN [b._key, LENGTH(a.pad), LENGTH(b.pad)]",
        );
        measure(
            &rt,
            &backend,
            &format!("cross-product join, pad outer {outer_pad} B inner {inner_pad} B"),
            "FOR a IN an FOR b IN dn FILTER a.k == b.k RETURN [b._key, LENGTH(a.pad), LENGTH(b.pad)]",
        );
    }
}
