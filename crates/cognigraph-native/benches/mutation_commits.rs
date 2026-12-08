//! Latency of many-row CGQL mutations on a persistent store, where each
//! durable commit waits for the disk: an `INSERT` of 500 bound rows, an
//! `UPSERT` of 500 bound rows matched by key (half update, half insert) and
//! a keyed `UPDATE` of 500 rows.
//!
//! Run: cargo bench -p cognigraph-native --bench mutation_commits
//! Resident store on a fresh file in the system temporary directory per run,
//! seeded with 250 documents; each line is the median and p90 of whole-query
//! latency and the median per row.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{ExecutionBudget, QueryMode, parse_and_execute_backend_with_options};
use serde_json::{Value, json};

const ROWS: usize = 500;
const ITERS: usize = 5;

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = samples[samples.len() / 2];
    println!(
        "{name:<44} median {:>9.1} ms   p90 {:>9.1} ms   {:>7.3} ms/row",
        median,
        samples[(samples.len() * 9) / 10],
        median / ROWS as f64
    );
}

struct Store {
    dir: PathBuf,
    backend: NativeBackend,
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn store(rt: &tokio::runtime::Runtime, run: usize) -> Store {
    let dir =
        std::env::temp_dir().join(format!("cg-mutation-commits-{}-{run}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let backend = NativeBackend::open(dir.join("store.redb")).unwrap();
    rt.block_on(backend.ensure_collection("users", CollectionType::Document))
        .unwrap();
    let seed: Vec<Value> = (0..ROWS / 2)
        .map(|n| json!({"_key": format!("u{n:05}"), "visits": 0}))
        .collect();
    backend.bulk_insert("users", seed).unwrap();
    Store { dir, backend }
}

fn measure(rt: &tokio::runtime::Runtime, name: &str, query: &str, keys: &[String]) {
    let binds = HashMap::from([("keys".to_string(), json!(keys))]);
    let mut samples = Vec::with_capacity(ITERS);
    for run in 0..ITERS {
        let store = store(rt, run);
        let start = Instant::now();
        let result = rt.block_on(parse_and_execute_backend_with_options(
            query,
            &store.backend,
            &binds,
            QueryMode::ReadWrite,
            ExecutionBudget::default(),
        ));
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        if let Err(err) = result {
            println!("{name:<44} error: {err}");
            return;
        }
    }
    report(name, samples);
}

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let fresh: Vec<String> = (ROWS..2 * ROWS).map(|n| format!("u{n:05}")).collect();
    // Half of these exist (the seed), half do not.
    let mixed: Vec<String> = (0..ROWS).map(|n| format!("u{n:05}")).collect();
    let seeded: Vec<String> = (0..ROWS)
        .map(|n| format!("u{:05}", n % (ROWS / 2)))
        .collect();
    measure(
        &rt,
        "INSERT 500 rows",
        "FOR k IN @keys INSERT {_key: k, visits: 1} INTO users",
        &fresh,
    );
    measure(
        &rt,
        "UPSERT 500 rows by key (half match)",
        "FOR k IN @keys UPSERT {_key: k} INSERT {_key: k, visits: 1} \
         UPDATE {visits: 2} IN users",
        &mixed,
    );
    measure(
        &rt,
        "UPDATE 500 keyed rows",
        "FOR k IN @keys UPDATE k WITH {visits: 3} IN users",
        &seeded,
    );
}
