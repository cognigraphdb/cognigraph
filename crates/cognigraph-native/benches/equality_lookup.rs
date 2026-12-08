//! Equality filter latency against the collection's size: a unique-indexed
//! field, the primary key, and the same value on an unindexed field (the
//! scan every equality used to take).
//!
//! Run: cargo bench -p cognigraph-native --bench equality_lookup
//! In-memory, persistent resident and persistent paged backends. Each probe
//! asks for one existing document; deterministic dataset so runs compare.

use std::time::Instant;

use cognigraph_core::{
    CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

const SIZES: [usize; 2] = [10_000, 100_000];
const ITERS: usize = 50;

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{name:<48} median {:>10.4} ms   p90 {:>10.4} ms",
        samples[samples.len() / 2],
        samples[(samples.len() * 9) / 10]
    );
}

fn seed(rt: &tokio::runtime::Runtime, backend: &NativeBackend, size: usize) {
    rt.block_on(backend.ensure_collection("people", CollectionType::Document))
        .unwrap();
    let docs: Vec<Value> = (0..size)
        .map(|i| {
            json!({"_key": format!("p{i:07}"), "email": format!("person{i}@example.org"),
                   "copy": format!("person{i}@example.org"), "team": i % 17,
                   "bio": "x".repeat(200)})
        })
        .collect();
    backend.bulk_insert("people", docs).unwrap();
    rt.block_on(backend.ensure_index(
        "people",
        &IndexDef {
            index_type: IndexType::Persistent,
            fields: vec!["email".into()],
            unique: true,
            sparse: false,
            name: None,
        },
    ))
    .unwrap();
}

fn eq(field: &str, value: Value) -> Vec<FieldPredicate> {
    vec![FieldPredicate {
        path: vec![field.to_string()],
        op: PredicateOp::Eq,
        value,
    }]
}

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("cg-eq-bench-{}", std::process::id()));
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
        ] {
            seed(&rt, &backend, size);
            for (name, field) in [
                ("unique field", "email"),
                ("primary key", "_key"),
                ("unindexed field", "copy"),
            ] {
                let samples = (0..ITERS)
                    .map(|i| {
                        let n = (i * 7919) % size;
                        let value = if field == "_key" {
                            json!(format!("p{n:07}"))
                        } else {
                            json!(format!("person{n}@example.org"))
                        };
                        let predicates = eq(field, value);
                        let started = Instant::now();
                        let rows = rt
                            .block_on(backend.list_documents_filtered(
                                "people",
                                &predicates,
                                None,
                                None,
                                None,
                            ))
                            .unwrap();
                        let ms = started.elapsed().as_secs_f64() * 1000.0;
                        assert_eq!(rows.len(), 1);
                        ms
                    })
                    .collect();
                report(&format!("{label:<9} {size:>7} {name}"), samples);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
