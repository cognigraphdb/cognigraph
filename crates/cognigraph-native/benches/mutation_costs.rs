//! Latency of many-row CGQL mutations: an `INSERT` of 2,000 bound rows, and
//! an `UPSERT` of 1,000 bound rows matched by email (half match, half
//! insert) into collections of two sizes, without and with a unique index
//! on the email field.
//!
//! Run: cargo bench -p cognigraph-native --bench mutation_costs
//! In-memory backend, a fresh store per run so every run does the same
//! writes; each line is the median and p90 of whole-query latency.

use std::collections::HashMap;
use std::time::Instant;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use cognigraph_query::{ExecutionBudget, QueryMode, parse_and_execute_backend_with_options};
use serde_json::{Value, json};

const SIZES: [usize; 2] = [2_000, 8_000];
const ITERS: usize = 5;

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{name:<62} median {:>10.3} ms   p90 {:>10.3} ms",
        samples[samples.len() / 2],
        samples[(samples.len() * 9) / 10]
    );
}

fn store(rt: &tokio::runtime::Runtime, size: usize, indexed: bool) -> NativeBackend {
    let backend = NativeBackend::new();
    rt.block_on(backend.ensure_collection("users", CollectionType::Document))
        .unwrap();
    if indexed {
        let index = IndexDef {
            index_type: IndexType::Persistent,
            fields: vec!["email".into()],
            unique: true,
            sparse: false,
            name: None,
        };
        rt.block_on(backend.ensure_index("users", &index)).unwrap();
    }
    let docs: Vec<Value> = (0..size)
        .map(|i| {
            json!({"_key": format!("u{i:07}"), "email": format!("e{i}@example.test"),
                        "body": "x".repeat(200)})
        })
        .collect();
    backend.bulk_insert("users", docs).unwrap();
    backend
}

fn measure(
    rt: &tokio::runtime::Runtime,
    name: &str,
    query: &str,
    rows: &[Value],
    fresh: impl Fn() -> NativeBackend,
) {
    let binds = HashMap::from([("rows".to_string(), Value::Array(rows.to_vec()))]);
    let mut samples = Vec::with_capacity(ITERS);
    let mut outcome = String::new();
    for _ in 0..ITERS {
        let backend = fresh();
        let start = Instant::now();
        let result = rt.block_on(parse_and_execute_backend_with_options(
            query,
            &backend,
            &binds,
            QueryMode::ReadWrite,
            ExecutionBudget::default(),
        ));
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        outcome = match result {
            Ok(_) => "ok".to_string(),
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
    let inserts: Vec<Value> = (0..2_000)
        .map(|i| json!({"_key": format!("n{i:07}"), "email": format!("n{i}@example.test")}))
        .collect();
    measure(
        &rt,
        "INSERT 2000 rows into an empty collection",
        "FOR r IN @rows INSERT r INTO users",
        &inserts,
        || store(&rt, 0, false),
    );
    for size in SIZES {
        // Half the emails exist (the last 500 of the collection), half are new.
        let upserts: Vec<Value> = (size - 500..size + 500)
            .map(|i| json!({"email": format!("e{i}@example.test"), "n": i}))
            .collect();
        for indexed in [false, true] {
            measure(
                &rt,
                &format!(
                    "{size}: UPSERT 1000 rows by email{}",
                    if indexed { ", unique index" } else { "" }
                ),
                "FOR r IN @rows UPSERT {email: r.email} INSERT r UPDATE {seen: true} IN users",
                &upserts,
                || store(&rt, size, indexed),
            );
        }
    }
}
