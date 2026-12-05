//! Latency of `UNIQUE`, `INTERSECTION` and `MINUS` against the size of
//! their input, at n and 4n values. Linear functions take about four times
//! as long at 4n; quadratic ones about sixteen.
//!
//! Run: cargo bench -p cognigraph-query --bench set_functions
//! Deterministic inputs (half the values repeat), median of whole-query
//! latency over an empty in-memory dataset.

use std::collections::HashMap;
use std::time::Instant;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

const SIZES: [usize; 2] = [5_000, 20_000];
const ITERS: usize = 7;

fn values(n: usize, salt: usize) -> Value {
    Value::Array(
        (0..n)
            .map(|i| {
                json!(format!(
                    "user{}@example.org",
                    (i * 7919 + salt) % (n / 2 + 1)
                ))
            })
            .collect(),
    )
}

fn main() {
    let data = InMemoryDataset::new();
    for n in SIZES {
        let binds = HashMap::from([
            ("a".to_string(), values(n, 0)),
            ("b".to_string(), values(n, 13)),
        ]);
        for (name, query) in [
            ("UNIQUE(@a)", "RETURN LENGTH(UNIQUE(@a))"),
            (
                "INTERSECTION(@a, @b)",
                "RETURN LENGTH(INTERSECTION(@a, @b))",
            ),
            ("MINUS(@a, @b)", "RETURN LENGTH(MINUS(@a, @b))"),
        ] {
            // A query may only be given the bind variables it uses.
            let binds: HashMap<String, Value> = binds
                .iter()
                .filter(|(name, _)| query.contains(&format!("@{name}")))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            let mut samples = Vec::with_capacity(ITERS);
            let mut result = Value::Null;
            for _ in 0..ITERS {
                let start = Instant::now();
                result = parse_and_execute(query, &data, &binds).unwrap()[0].clone();
                samples.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!(
                "{n:>6} values  {name:<22} -> {result:<6} median {:>10.3} ms",
                samples[ITERS / 2]
            );
        }
    }
}
