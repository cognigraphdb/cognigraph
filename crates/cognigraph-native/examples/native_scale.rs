//! Offline scale probe. See docs/architecture/native-storage.md.
//! Run seed and measure as separate processes over a new disposable store.
use cognigraph_core::{
    CollectionType, Direction, EdgeSource, GraphBackend, TraversalOpts, VectorSearchOpts,
};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;
use std::{collections::BinaryHeap, time::Instant};

fn bits(row: usize, word: usize) -> u64 {
    let mut x = ((row as u64) << 16 | word as u64).wrapping_add(0x9e3779b97f4a7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

fn vector(row: usize, dim: usize) -> Vec<i32> {
    (0..dim / 64)
        .flat_map(|w| {
            let v = bits(row, w);
            (0..64).map(move |bit| if (v >> bit) & 1 == 1 { 1 } else { -1 })
        })
        .collect()
}

// All vectors have the same norm. Ascending Hamming distance, then row
// number, is descending exact cosine, then lexicographic zero-padded key.
fn exact(n: usize, dim: usize, query: usize) -> Vec<String> {
    let mut best = BinaryHeap::new();
    for row in 0..n {
        let distance: u32 = (0..dim / 64)
            .map(|w| (bits(row, w) ^ bits(query, w)).count_ones())
            .sum();
        best.push((distance, row));
        if best.len() > 10 {
            best.pop();
        }
    }
    best.into_sorted_vec()
        .iter()
        .map(|(_, i)| format!("d{i:08}"))
        .collect()
}

async fn seed(db: &NativeBackend, n: usize, dim: usize) {
    db.ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    let vertices = vertex_count(n, dim);
    for start in (0..vertices).step_by(2048) {
        let batch = (start..vertices.min(start + 2048))
            .map(|i| {
                let mut row = json!({"_key":format!("d{i:08}"),"n":i});
                if dim > 0 {
                    row["embedding"] = json!(vector(i, dim));
                }
                row
            })
            .collect();
        db.bulk_insert("docs", batch).unwrap();
    }
    if dim == 0 {
        db.ensure_collection("rels", CollectionType::Edge)
            .await
            .unwrap();
        for start in (0..n).step_by(4096) {
            let rows=(start..n.min(start+4096)).map(|i|{
                let dest=(i/4+1+(i%4)*17)%vertices;
                json!({"_key":format!("e{i:08}"),"_from":format!("docs/d{:08}",i/4),"_to":format!("docs/d{dest:08}"),"confidence":if i%2==0{0.9}else{0.1}})
            }).collect();
            db.bulk_insert("rels", rows).unwrap();
        }
    }
}

fn report(label: &str, mut us: Vec<f64>) {
    let first = us.remove(0);
    us.sort_by(f64::total_cmp);
    let at = |p: usize| us[(us.len() * p).div_ceil(100) - 1];
    println!(
        "{label} first_us={first:.2} warm_n={} p50_us={:.2} p95_us={:.2} p99_us={:.2} ops_s={:.2}",
        us.len(),
        at(50),
        at(95),
        at(99),
        1e6 * us.len() as f64 / us.iter().sum::<f64>()
    );
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [phase, file, mode, rows, dims, reps] = args.as_slice() else {
        panic!("seed|measure|points STORE resident|paged ROWS DIMS SAMPLES")
    };
    let (n, d, k) = (
        rows.parse::<usize>().unwrap(),
        dims.parse::<usize>().unwrap(),
        reps.parse::<usize>().unwrap(),
    );
    assert!(matches!(phase.as_str(), "seed" | "measure" | "points"));
    assert!(d.is_multiple_of(64) && n >= 100 && n.is_multiple_of(4) && k > 0);
    let (vectors, storage) = match mode.as_str() {
        "resident" => (VectorMode::Embedded, StorageMode::Resident),
        "paged" => (VectorMode::Sidecar, StorageMode::Paged),
        _ => panic!("invalid storage mode"),
    };
    if phase == "seed" {
        assert!(!std::path::Path::new(file).exists());
    } else {
        assert!(std::path::Path::new(file).is_file());
    }
    let start = Instant::now();
    let db = NativeBackend::open_with_modes(file, vectors, storage, 64 * 1024 * 1024).unwrap();
    println!(
        "{phase} {mode} n={n} dim={d} open_ms={:.2}",
        start.elapsed().as_secs_f64() * 1000.
    );
    if phase == "seed" {
        seed(&db, n, d).await;
    }
    if phase == "points" {
        let mut times = vec![];
        for (i, timed) in point_samples(k, vertex_count(n, d)) {
            let key = format!("d{i:08}");
            let t = Instant::now();
            let row = db.get_document("docs", &key).await.unwrap().unwrap();
            if timed {
                times.push(t.elapsed().as_secs_f64() * 1e6);
            }
            assert_eq!(row["_key"], key);
        }
        report("point", times);
    } else if d > 0 {
        let opts = VectorSearchOpts {
            limit: 10,
            threshold: None,
            model_name: None,
            filter: Vec::new(),
        };
        let mut times = vec![];
        let mut top = Vec::new();
        for i in 0..=if phase == "seed" { 0 } else { k } {
            let q: Vec<_> = vector(n + i, d).into_iter().map(f64::from).collect();
            let t = Instant::now();
            let hits = db.vector_search("docs", &q, &opts).await.unwrap();
            times.push(t.elapsed().as_secs_f64() * 1e6);
            assert_eq!(hits.len(), 10);
            if i < 5 {
                top.push(hits);
            }
        }
        if phase != "seed" {
            report("vector", times);
            let mut matched = 0;
            for (i, hits) in top.iter().enumerate() {
                let gold = exact(n, d, n + i);
                matched += hits
                    .iter()
                    .filter(|h| gold.iter().any(|key| h.document["_key"] == *key))
                    .count();
            }
            println!("recall10={matched}/{}", top.len() * 10);
        }
    } else if phase != "seed" {
        for depth in 1..=5 {
            let expected = expected_paths(vertex_count(n, d), depth as usize);
            let opts = TraversalOpts {
                max_depth: depth,
                min_depth: 1,
                edges: vec![EdgeSource::new("rels", Direction::Outbound)],
                min_confidence: Some(0.5),
                path_decay: 1.0,
                unique_vertices: Default::default(),
                target: None,
            };
            let mut times = vec![];
            for _ in 0..=k {
                let t = Instant::now();
                let paths = db.traverse("docs/d00000000", &opts).await.unwrap();
                times.push(t.elapsed().as_secs_f64() * 1e6);
                assert_eq!(paths.len(), expected);
            }
            report(&format!("depth={depth}"), times);
        }
    }
}

fn vertex_count(rows: usize, dims: usize) -> usize {
    if dims == 0 { rows / 4 } else { rows }
}

fn point_samples(samples: usize, vertices: usize) -> impl Iterator<Item = (usize, bool)> {
    let rotation = vertices.min(64);
    // Report key zero's first access separately. Prime the other sampled
    // keys before starting the timed rotation at key one.
    std::iter::once((0, true))
        .chain((1..=samples.min(rotation - 1)).map(|key| (key, false)))
        .chain((1..=samples).map(move |i| (i % rotation, true)))
}

/// Count simple path prefixes from the seed formula outside the timed loop.
/// Only edges 0 and 2 meet the confidence cutoff. Parallel edges contribute
/// separately, but a destination already on this path contributes nothing.
fn expected_paths(vertices: usize, depth: usize) -> usize {
    fn visit(vertices: usize, remaining: usize, path: &mut Vec<usize>) -> usize {
        if remaining == 0 {
            return 0;
        }
        let current = *path.last().unwrap();
        let mut count = 0;
        for offset in [1, 35] {
            let next = (current + offset) % vertices;
            if !path.contains(&next) {
                path.push(next);
                count += 1 + visit(vertices, remaining - 1, path);
                path.pop();
            }
        }
        count
    }
    visit(vertices, depth, &mut vec![0])
}

#[test]
fn graph_counts_skip_cycles_but_keep_parallel_edges() {
    for depth in 1..=5 {
        // At 35 vertices the second edge returns to the current vertex.
        assert_eq!(expected_paths(35, depth), depth);
        // At 34 both edges reach the next vertex with different edge keys.
        for vertices in [34, 2500] {
            assert_eq!(expected_paths(vertices, depth), (2_usize << depth) - 2);
        }
    }
    assert_eq!(expected_paths(36, 2), 4);
}

#[test]
fn warm_points_always_revisit_primed_keys() {
    for vertices in [25, 64, 100] {
        for count in [1, 63, 2000] {
            let mut seen = [false; 64];
            let mut timed = 0;
            for (key, measure) in point_samples(count, vertices) {
                assert!(key < vertices, "missing vertex {key} of {vertices}");
                if measure {
                    if timed > 0 {
                        assert!(seen[key], "first access to {key} in warm window");
                    }
                    timed += 1;
                }
                seen[key] = true;
            }
            assert_eq!(timed, count + 1);
        }
    }
}
