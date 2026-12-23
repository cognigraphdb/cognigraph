//! A CGQL traversal over several edge collections returns the same rows from
//! the in-memory engine and from every storage mode, and those of one
//! collection that holds all the edges.

use std::collections::HashMap;
use std::path::PathBuf;

use cognigraph_core::{CollectionType, GraphBackend, MAX_TRAVERSAL_PATHS};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    InMemoryDataset, QueryMode, parse_and_execute, parse_and_execute_backend_with_mode,
};
use serde_json::{Value, json};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let name = format!("cognigraph-edge-collections-{}", uuid::Uuid::new_v4());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A small reproducible generator.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }
}

fn backends(dir: &TempDir) -> Vec<(&'static str, NativeBackend)> {
    let open = |name: &str, vector, storage| {
        NativeBackend::open_with_modes(dir.0.join(name), vector, storage, 1 << 20).unwrap()
    };
    vec![
        ("memory", NativeBackend::new()),
        (
            "embedded",
            open("embedded.redb", VectorMode::Embedded, StorageMode::Resident),
        ),
        (
            "sidecar",
            open("sidecar.redb", VectorMode::Sidecar, StorageMode::Resident),
        ),
        (
            "paged",
            open("paged.redb", VectorMode::Sidecar, StorageMode::Paged),
        ),
    ]
}

/// Collections and what each holds, `n` the vertices.
type Graph = Vec<(&'static str, Vec<Value>)>;

fn vertices(count: usize) -> Vec<Value> {
    let vertex = |i| json!({"_key": format!("k{i}")});
    (0..count).map(vertex).collect()
}

async fn seed(backend: &NativeBackend, graph: &Graph) {
    for (name, rows) in graph {
        let kind = match *name {
            "n" => CollectionType::Document,
            _ => CollectionType::Edge,
        };
        backend.drop_collection(name).await.ok();
        backend.ensure_collection(name, kind).await.unwrap();
        backend.bulk_insert(name, rows.clone()).unwrap();
    }
}

/// The same graph for the in-memory engine, its edges in another order.
fn dataset(graph: &Graph) -> InMemoryDataset {
    graph
        .iter()
        .fold(InMemoryDataset::new(), |dataset, (name, rows)| {
            let rows = rows.iter().map(|row| {
                let mut row = row.clone();
                row["_id"] = json!(format!("{name}/{}", row["_key"].as_str().unwrap()));
                row
            });
            let mut rows: Vec<Value> = rows.collect();
            if *name != "n" {
                rows.reverse();
            }
            dataset.with_collection(*name, rows)
        })
}

async fn rows(backend: &NativeBackend, query: &str) -> Result<Vec<Value>, String> {
    parse_and_execute_backend_with_mode(query, backend, &HashMap::new(), QueryMode::ReadWrite)
        .await
        .map_err(|error| error.to_string())
}

/// `tag` names an edge the same in both graphs.
const PATH: &str = "{ v: v._id, e: e.tag, depth: p.depth, score: p.score,
     vs: (FOR x IN p.vertices RETURN x._id), es: (FOR x IN p.edges RETURN x.tag) }";

const NAMES: [&str; 3] = ["ea", "eb", "ec"];

/// A graph of three edge collections, and the same with all edges in `every`.
/// An edge of a collection listed as INBOUND is turned round in `every`, and
/// its key begins with the collection's place in the list, so a traversal of
/// `every` in one direction meets the same edges in the same order.
fn graphs(dice: &mut Dice, listed: &[usize], directions: &[&str]) -> (Graph, Vec<Value>) {
    let count = 2 + dice.roll(6);
    let mut graph: Graph = vec![("n", vertices(count))];
    let mut every = Vec::new();
    for (at, name) in NAMES.iter().enumerate() {
        let mut edges = Vec::new();
        for number in 0..dice.roll(8) {
            // Self-loops, parallel edges and an end without a document; the
            // keys of the collections are the same ones.
            let (from, to) = (dice.roll(count), dice.roll(count + 1));
            let (from, to) = (format!("n/k{from}"), format!("n/k{to}"));
            let confidence = json!((1 + dice.roll(10)) as f64 / 10.0);
            let edge = |key: String, from: &str, to: &str| {
                json!({"_key": key, "tag": format!("{name}{number}"),
                    "_from": from, "_to": to, "confidence": confidence})
            };
            edges.push(edge(format!("e{number}"), &from, &to));
            if let Some(place) = listed.iter().position(|listed| *listed == at) {
                let key = format!("{place}-{number}");
                every.push(match directions[place] {
                    "INBOUND" => edge(key, &to, &from),
                    _ => edge(key, &from, &to),
                });
            }
        }
        graph.push((name, edges));
    }
    (graph, every)
}

#[tokio::test]
async fn several_collections_give_the_paths_of_one_that_holds_all_edges() {
    let dir = TempDir::new();
    let backends = backends(&dir);
    let mut dice = Dice(0xfeed_beef);
    let mut compared = 0;
    for round in 0..240 {
        // Two or three of the collections, in some order.
        let mut listed = vec![0, 1, 2];
        listed.rotate_left(dice.roll(3));
        if dice.roll(2) == 0 {
            listed.swap(0, 1);
        }
        listed.truncate(2 + dice.roll(2));
        let any = dice.roll(3) == 0;
        let directions: Vec<&str> = listed
            .iter()
            .map(|_| match any {
                true => "ANY",
                false => ["OUTBOUND", "INBOUND"][dice.roll(2)],
            })
            .collect();
        let (mut graph, every) = graphs(&mut dice, &listed, &directions);
        graph.push(("every", every));

        // The direction of the range stands for the first one.
        let edges = listed.iter().zip(&directions).enumerate();
        let edges: Vec<String> = edges
            .map(|(place, (at, direction))| match place {
                0 => NAMES[*at].to_string(),
                _ => format!("{direction} {}", NAMES[*at]),
            })
            .collect();
        let unique = ["path", "global"][dice.roll(2)];
        let (min, least) = (dice.roll(3), dice.roll(6) as f64 / 10.0);
        let max = min + dice.roll(4);
        let query = |start: &str, direction: &str, edges: &str| {
            format!(
                "{start} FOR v, e, p IN {min}..{max} {direction} s._id {edges}
                 OPTIONS {{ minConfidence: {least}, uniqueVertices: \"{unique}\" }} RETURN {PATH}"
            )
        };
        let memory = dataset(&graph);
        for start in ["FOR s IN n", r#"FOR s IN [{ _id: "n/k0" }]"#] {
            let several = query(start, directions[0], &edges.join(", "));
            let context = format!("round {round}: {several} over {graph:?}");
            let one = query(start, if any { "ANY" } else { "OUTBOUND" }, "every");
            let mut wanted = parse_and_execute(&one, &memory, &HashMap::new()).unwrap();
            let mut found = parse_and_execute(&several, &memory, &HashMap::new())
                .unwrap_or_else(|error| panic!("{context}: {error}"));
            compared += found.len();
            for (mode, backend) in backends.iter().filter(|_| round % 10 == 0) {
                seed(backend, &graph).await;
                assert_eq!(
                    rows(backend, &several).await.unwrap(),
                    found,
                    "{mode} {context}"
                );
            }
            if any {
                // One collection is finished before the next begins, while
                // `every` takes all outbound edges first: the same paths in
                // another order, and of equal ones perhaps another is kept.
                let kept = |row: &Value| match unique {
                    "global" => json!([row["v"], row["depth"], row["score"]]).to_string(),
                    _ => row.to_string(),
                };
                wanted.sort_by_key(kept);
                found.sort_by_key(kept);
                if unique == "global" {
                    let best = |rows: &[Value]| rows.iter().map(kept).collect::<Vec<_>>();
                    let (wanted, found) = (best(&wanted), best(&found));
                    assert_eq!(found, wanted, "{context}");
                    continue;
                }
            }
            assert_eq!(found, wanted, "{context}");
        }
    }
    assert!(compared > 3_000, "only {compared} rows were compared");
}

/// `count` edges from `k0`, each to a vertex of its own.
fn spokes(prefix: &str, count: usize) -> Vec<Value> {
    let edge = |i| {
        json!({"_key": format!("e{i:05}"), "_from": "n/k0",
            "_to": format!("n/{prefix}{i}")})
    };
    (0..count).map(edge).collect()
}

#[tokio::test]
async fn the_limits_hold_for_the_whole_traversal() {
    let dir = TempDir::new();
    let half = MAX_TRAVERSAL_PATHS / 2;
    let count = |edges: &str| {
        format!(r#"FOR v IN 1..1 OUTBOUND "n/k0" {edges} COLLECT WITH COUNT INTO n RETURN n"#)
    };
    for (mode, backend) in backends(&dir) {
        // Together exactly as many paths as are allowed, then one more.
        let mut graph = vec![
            ("n", vertices(1)),
            ("ea", spokes("a", half)),
            ("eb", spokes("b", half)),
        ];
        seed(&backend, &graph).await;
        assert_eq!(
            rows(&backend, &count("ea, eb")).await.unwrap(),
            [json!(MAX_TRAVERSAL_PATHS)],
            "{mode}"
        );
        graph[2].1 = spokes("b", half + 1);
        seed(&backend, &graph).await;
        let refused = rows(&backend, &count("ea, eb")).await.unwrap_err();
        assert!(
            refused.contains("expands more than 10000 paths; follow fewer edge collections,"),
            "{mode}: {refused}"
        );
        let alone = rows(&backend, &count("eb")).await.unwrap();
        assert_eq!(alone, [json!(half + 1)], "{mode}");
    }

    // Two edges of 40 MiB are above the limit of 64 MiB, each is below it.
    let backend = NativeBackend::new();
    let heavy = |to: &str| {
        vec![
            json!({"_key": "e", "_from": "n/k0", "_to": format!("n/{to}"),
            "text": "x".repeat(40 << 20)}),
        ]
    };
    let graph = vec![("n", vertices(1)), ("ea", heavy("a")), ("eb", heavy("b"))];
    seed(&backend, &graph).await;
    let refused = rows(&backend, &count("ea, eb")).await.unwrap_err();
    assert!(refused.contains("more than 64 MiB"), "{refused}");
    assert_eq!(rows(&backend, &count("ea")).await.unwrap(), [json!(1)]);
}

#[tokio::test]
async fn a_change_in_any_listed_collection_shows_in_the_next_traversal() {
    let dir = TempDir::new();
    let query = r#"FOR v, e, p IN 1..2 OUTBOUND "n/k0" ea, INBOUND eb
                   RETURN (FOR x IN p.edges RETURN x._id)"#;
    let edge = |key: &str, from: &str, to: &str| json!({"_key": key, "_from": format!("n/{from}"), "_to": format!("n/{to}")});
    for (mode, backend) in backends(&dir) {
        let graph = vec![
            ("n", vertices(4)),
            ("ea", vec![edge("1", "k0", "k1")]),
            ("eb", vec![edge("1", "k2", "k1")]),
        ];
        seed(&backend, &graph).await;
        let found = || async { json!(rows(&backend, query).await.unwrap()) };
        assert_eq!(found().await, json!([["ea/1"], ["ea/1", "eb/1"]]), "{mode}");
        let second = edge("2", "k3", "k0");
        backend.create_edge("eb", second).await.unwrap();
        let wanted = json!([["ea/1"], ["eb/2"], ["ea/1", "eb/1"]]);
        assert_eq!(found().await, wanted, "{mode}");
        backend.delete_document("ea", "1").await.unwrap();
        assert_eq!(found().await, json!([["eb/2"]]), "{mode}");
        backend.drop_collection("eb").await.unwrap();
        let error = rows(&backend, query).await.unwrap_err();
        assert!(error.contains("eb"), "{mode}: {error}");
    }
}

#[tokio::test]
async fn a_mutation_reads_through_several_collections() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        let edge = |from: &str, to: &str| {
            vec![json!({"_key": "e", "_from": format!("n/{from}"), "_to": format!("n/{to}")})]
        };
        let graph = vec![
            ("n", vertices(4)),
            ("ea", edge("k0", "k1")),
            ("eb", edge("k1", "k2")),
        ];
        seed(&backend, &graph).await;
        let query = r#"FOR v IN 1..5 OUTBOUND "n/k0" ea, eb
                       UPDATE v._key WITH { seen: true } IN n RETURN NEW._key"#;
        let found = rows(&backend, query).await.unwrap();
        assert_eq!(found, [json!("k1"), json!("k2")], "{mode}");
    }
}
