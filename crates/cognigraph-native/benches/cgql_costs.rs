//! Per-row costs of CGQL list membership and pattern tests, run through
//! the in-memory backend: `IN` against a bind-variable list pushed down to
//! the scan, the same test evaluated by the executor, `REGEX_TEST`, and a
//! semi-join against a subquery held in a `LET`.
//!
//! Run: cargo bench -p cognigraph-native --bench cgql_costs
//! Deterministic dataset so runs compare; each line is the median and p90
//! of whole-query latency.

use std::collections::HashMap;
use std::time::Instant;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

const USERS: usize = 20_000;
const ROLES: usize = 1_000;
const ITERS: usize = 15;

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{name:<56} median {:>9.3} ms   p90 {:>9.3} ms",
        samples[samples.len() / 2],
        samples[(samples.len() * 9) / 10]
    );
}

fn measure(
    rt: &tokio::runtime::Runtime,
    backend: &NativeBackend,
    name: &str,
    query: &str,
    binds: &HashMap<String, Value>,
) {
    let mut samples = Vec::with_capacity(ITERS);
    let mut rows = 0;
    for _ in 0..ITERS {
        let start = Instant::now();
        match rt.block_on(backend.query(query, binds.clone())) {
            Ok(result) => rows = result.len(),
            Err(err) => {
                println!("{name:<56} error: {err}");
                return;
            }
        }
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    report(&format!("{name} ({rows} rows)"), samples);
}

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let backend = NativeBackend::new();
    rt.block_on(backend.ensure_collection("users", CollectionType::Document))
        .unwrap();
    rt.block_on(backend.ensure_collection("roles", CollectionType::Document))
        .unwrap();
    let users: Vec<Value> = (0..USERS)
        .map(|i| {
            json!({"_key": format!("u{i:06}"), "team": (i * 7919) % 5_000,
                   "email": format!("person{i}@example.org"),
                   "role": format!("role{}", (i * 31) % (ROLES * 2))})
        })
        .collect();
    backend.bulk_insert("users", users).unwrap();
    let roles: Vec<Value> = (0..ROLES)
        .map(|i| json!({"_key": format!("r{i:05}"), "name": format!("role{}", i * 2)}))
        .collect();
    backend.bulk_insert("roles", roles).unwrap();

    for len in [10_usize, 1_000] {
        let list: Vec<Value> = (0..len).map(|i| json!(i * 5)).collect();
        let binds = HashMap::from([("list".to_string(), Value::Array(list))]);
        measure(
            &rt,
            &backend,
            &format!("IN @list, {len} values, pushed to the scan"),
            "FOR u IN users FILTER u.team IN @list RETURN u._key",
            &binds,
        );
        measure(
            &rt,
            &backend,
            &format!("IN @list, {len} values, evaluated per row"),
            "FOR u IN users FILTER u.team + 0 IN @list RETURN u._key",
            &binds,
        );
    }
    measure(
        &rt,
        &backend,
        "REGEX_TEST per row",
        "FOR u IN users FILTER REGEX_TEST(u.email, \"^person1[0-9]*7@\") RETURN u._key",
        &HashMap::new(),
    );
    measure(
        &rt,
        &backend,
        &format!("semi-join: {USERS} users IN a LET of {ROLES} names"),
        "LET names = (FOR r IN roles RETURN r.name) \
         FOR u IN users FILTER u.role IN names RETURN u._key",
        &HashMap::new(),
    );
}
