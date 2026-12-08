//! Per-batch ingest time over a long job: a job of many 25-chunk batches into
//! one space, then a one-chunk ingest into another space. With rows selected
//! per chunk, the last batches cost what the first ones did.
//!
//! `cargo bench -p cognigraph-construct --bench ingest_batches`

use std::time::{Duration, Instant};

use cognigraph_construct::{Chunk, EntityDef, RelationRule, SpaceType, ingest_chunks};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};

const BATCHES: usize = 80;
const BATCH_SIZE: usize = 25;
const WINDOW: usize = 5;

fn space() -> SpaceType {
    SpaceType {
        id: "bench".into(),
        name: "bench".into(),
        version: 1,
        description: String::new(),
        entities: ["Alpha", "Beta", "Gamma", "Delta"]
            .into_iter()
            .map(|name| EntityDef {
                name: name.into(),
                entity_type: "bench".into(),
                aliases: Vec::new(),
            })
            .collect(),
        relation_rules: vec![RelationRule {
            source: "Alpha".into(),
            relation: "LINKS".into(),
            target: "Beta".into(),
            when_any: vec!["links beta".into()],
            require_in_sentence: Vec::new(),
            trigger_provenance: Default::default(),
        }],
    }
}

fn batch(n: usize) -> Vec<Chunk> {
    (0..BATCH_SIZE)
        .map(|i| Chunk {
            id: format!("doc{n}-chunk{i}"),
            title: String::new(),
            text: format!(
                "Section {n}.{i}: Alpha links Beta. Gamma and Delta are noted here, \
                 and Alpha links Beta again in a later sentence."
            ),
        })
        .collect()
}

fn mean_ms(times: &[Duration]) -> f64 {
    times.iter().map(Duration::as_secs_f64).sum::<f64>() * 1000.0 / times.len() as f64
}

fn run(label: &str, backend: &NativeBackend) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let config = space();
    let mut times = Vec::with_capacity(BATCHES);
    for n in 0..BATCHES {
        let chunks = batch(n);
        let started = Instant::now();
        runtime
            .block_on(ingest_chunks(backend, "job", &config, &chunks, &[]))
            .unwrap();
        times.push(started.elapsed());
    }
    let started = Instant::now();
    runtime
        .block_on(ingest_chunks(
            backend,
            "other",
            &config,
            &[Chunk {
                id: "one".into(),
                title: String::new(),
                text: "Alpha links Beta.".into(),
            }],
            &[],
        ))
        .unwrap();
    let single = started.elapsed();
    println!(
        "{label}: batches 1-{WINDOW} {:.2} ms/batch, batches {}-{BATCHES} {:.2} ms/batch, \
         one-chunk ingest into another space after {} chunks: {:.2} ms",
        mean_ms(&times[..WINDOW]),
        BATCHES - WINDOW + 1,
        mean_ms(&times[BATCHES - WINDOW..]),
        BATCHES * BATCH_SIZE,
        single.as_secs_f64() * 1000.0
    );
}

fn main() {
    run("memory", &NativeBackend::new());
    let dir = std::env::temp_dir().join(format!("cg-ingest-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    {
        let paged = NativeBackend::open_with_modes(
            dir.join("paged.redb"),
            VectorMode::Sidecar,
            StorageMode::Paged,
            64 << 20,
        )
        .unwrap();
        run("paged", &paged);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
