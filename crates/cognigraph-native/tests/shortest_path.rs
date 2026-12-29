//! A CGQL traversal with a target returns the same path from the in-memory
//! engine and from every storage mode, and it is the one that the list of all
//! paths, or the traversal that keeps each vertex once, says it should be.

use std::collections::HashMap;
use std::path::PathBuf;

use cognigraph_core::{
    CollectionType, GraphBackend, PathOrder, PathWorth, TraversalOpts, is_better_score,
};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    InMemoryDataset, QueryMode, parse_and_execute, parse_and_execute_backend_with_mode,
};
use serde_json::{Value, json};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let name = format!("cognigraph-shortest-path-{}", uuid::Uuid::new_v4());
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

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.roll(of.len())]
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

/// The edge collections of every graph, `rel` listed first in a query.
const EDGES: [&str; 2] = ["rel", "cites"];

/// A graph: its vertices `n/k0`, `n/k1`, … and the edges of both collections.
struct Graph {
    vertices: usize,
    edges: [Vec<Value>; 2],
}

fn edge(key: &str, from: usize, to: usize, confidence: Option<Value>) -> Value {
    let mut edge = json!({"_key": key, "_from": format!("n/k{from}"), "_to": format!("n/k{to}")});
    if let Some(confidence) = confidence {
        edge["confidence"] = confidence;
    }
    edge
}

impl Graph {
    /// One edge collection, its edges given as `from`, `to` and confidence.
    fn of(vertices: usize, edges: &[(usize, usize, f64)]) -> Self {
        let edges = edges
            .iter()
            .enumerate()
            .map(|(at, (from, to, confidence))| {
                edge(&format!("e{at:05}"), *from, *to, Some(json!(confidence)))
            });
        Self {
            vertices,
            edges: [edges.collect(), Vec::new()],
        }
    }

    /// Loops, parallel edges, ends without a document, and confidences of
    /// every kind, among them products of others.
    fn random(dice: &mut Dice) -> Self {
        let vertices = 2 + dice.roll(7);
        let edges = EDGES.map(|_| {
            let edges = (0..dice.roll(12)).map(|number| {
                let confidence = match dice.roll(8) {
                    0 => None,
                    1 => Some(json!("0.1")),
                    2 => Some(Value::Null),
                    3 => Some(json!(dice.pick(&[-1.0, 0.0, 1.5, 3.0]))),
                    _ => Some(json!(dice.pick(&[0.25, 0.5, 0.64, 0.75, 0.8, 1.0]))),
                };
                // The same keys in both collections.
                let key = format!("e{number:05}");
                let (from, to) = (dice.roll(vertices), dice.roll(vertices + 1));
                edge(&key, from, to, confidence)
            });
            edges.collect::<Vec<_>>()
        });
        Self { vertices, edges }
    }

    async fn seed(&self, backend: &NativeBackend) {
        let collections = [("n", CollectionType::Document)]
            .into_iter()
            .chain(EDGES.map(|name| (name, CollectionType::Edge)));
        for (name, kind) in collections {
            backend.drop_collection(name).await.ok();
            backend.ensure_collection(name, kind).await.unwrap();
        }
        let docs = (0..self.vertices).map(|i| json!({"_key": format!("k{i}")}));
        backend.bulk_insert("n", docs.collect()).unwrap();
        for (name, edges) in EDGES.iter().zip(&self.edges) {
            backend.bulk_insert(name, edges.clone()).unwrap();
        }
    }

    /// The same graph for the in-memory engine, its edges in another order.
    fn dataset(&self) -> InMemoryDataset {
        let docs = (0..self.vertices)
            .map(|i| json!({"_key": format!("k{i}"), "_id": format!("n/k{i}")}))
            .collect();
        let mut dataset = InMemoryDataset::new().with_collection("n", docs);
        for (name, edges) in EDGES.iter().zip(&self.edges) {
            let edges = edges.iter().rev().map(|edge| {
                let mut edge = edge.clone();
                edge["_id"] = json!(format!("{name}/{}", edge["_key"].as_str().unwrap()));
                edge
            });
            dataset.insert_collection(*name, edges.collect());
        }
        dataset
    }
}

fn binds(value: &Value) -> HashMap<String, Value> {
    value.as_object().unwrap().clone().into_iter().collect()
}

async fn rows(backend: &NativeBackend, query: &str, vars: &Value) -> Result<Vec<Value>, String> {
    parse_and_execute_backend_with_mode(query, backend, &binds(vars), QueryMode::ReadWrite)
        .await
        .map_err(|error| error.to_string())
}

/// A row as a whole: the vertex, the last edge and the path. The stores add
/// `_rev` to a document.
const ROW: &str = "{ v: v._id, k: v._key, e: e._id, depth: p.depth, score: p.score,
     vs: (FOR x IN p.vertices RETURN [x._id, x._key]), es: (FOR x IN p.edges RETURN x._id),
     cs: (FOR x IN p.edges RETURN x.confidence) }";

/// How a search by score values a path.
fn value(path: &Value) -> f64 {
    let confidences = path["cs"].as_array().unwrap().iter();
    confidences.fold(1.0, |value, confidence| {
        value * confidence.as_f64().unwrap_or(1.0).clamp(0.0, 1.0) * 0.8
    })
}

/// Of all paths in the order found the best, of equal ones the shortest, and
/// of those the first.
fn best_of(paths: &[Value]) -> Option<&Value> {
    paths.iter().reduce(|best, path| {
        let better = is_better_score(value(path), value(best))
            || !is_better_score(value(best), value(path))
                && path["depth"].as_u64() < best["depth"].as_u64();
        if better { path } else { best }
    })
}

#[tokio::test]
async fn the_path_is_the_one_that_other_queries_find() {
    let dir = TempDir::new();
    let backends = backends(&dir);
    let mut dice = Dice(0x5ea1_0f5e);
    let (mut paths, mut longer) = (0, 0);
    for round in 0..150 {
        let graph = Graph::random(&mut dice);
        let memory = graph.dataset();
        // The stores get every fifth graph.
        let stores = if round % 5 == 0 { &backends[..] } else { &[] };
        for (_, backend) in stores {
            graph.seed(backend).await;
        }
        let directions = ["OUTBOUND", "INBOUND", "ANY"];
        let (first, second) = (dice.pick(&directions), dice.pick(&directions));
        // A path without a repeated vertex has an edge less than the graph
        // has vertices.
        let (min, max) = (dice.roll(2), 1 + dice.roll(9));
        let least = dice.pick(&[-2.0, 0.25, 0.5]);
        for target in 0..=graph.vertices {
            let vars = json!({"a": format!("n/k{}", dice.roll(graph.vertices)),
                "b": format!("n/k{target}"), "least": least});
            let run = |ends: &str, options: &str, filter: &str| {
                let query = format!(
                    "FOR v, e, p IN {min}..{max} {first} {ends} rel, {second} cites
                     OPTIONS {{ minConfidence: @least{options} }} {filter} RETURN {ROW}"
                );
                let vars = binds(&vars);
                let used = vars
                    .into_iter()
                    .filter(|(name, _)| query.contains(&format!("@{name}")));
                let vars: Value = json!(used.collect::<HashMap<_, _>>());
                (query, vars)
            };
            let in_memory = |(query, vars): (String, Value)| {
                parse_and_execute(&query, &memory, &binds(&vars))
                    .unwrap_or_else(|error| panic!("{query}: {error}"))
            };
            let only = "FILTER v._id == @b";
            let global = in_memory(run("@a", ", uniqueVertices: \"global\"", only));
            let every = in_memory(run("@a", "", only));
            for (prefer, wanted) in [("steps", global.first()), ("score", best_of(&every))] {
                let (query, vars) = run("@a TO @b", &format!(", prefer: \"{prefer}\""), "");
                let context = format!("round {round}: {query} {vars} over {:?}", graph.edges);
                let found = in_memory((query.clone(), vars.clone()));
                if wanted.is_some_and(|wanted| prefer == "score" && value(wanted) == 0.0) {
                    // Every path over an edge of zero is as good as another.
                    let depth = |path: Option<&Value>| path.map(|path| path["depth"].clone());
                    assert_eq!(depth(found.first()), depth(wanted), "{context}");
                } else {
                    assert_eq!(
                        found.iter().collect::<Vec<_>>(),
                        Vec::from_iter(wanted),
                        "{context}"
                    );
                }
                paths += found.len();
                longer += usize::from(
                    found.first().map(|path| &path["depth"])
                        != global.first().map(|path| &path["depth"]),
                );
                for (mode, backend) in stores {
                    let stored = rows(backend, &query, &vars).await.unwrap();
                    assert_eq!(stored, found, "{mode}, {context}");
                }
            }
        }
    }
    assert!(paths > 500, "only {paths} paths were compared");
    assert!(
        longer > 20,
        "only {longer} best paths have more steps than the shortest"
    );
}

/// All paths of a list in the order they should come in. The list is that of a
/// traversal, whose first path comes first among equal ones.
fn in_order(paths: &[Value], prefer: &str) -> Vec<Value> {
    let opts = json!({"edges": [], "target": {"vertex": "", "prefer": prefer}, "path_decay": 0.8});
    let order = PathOrder::of(&serde_json::from_value::<TraversalOpts>(opts).unwrap());
    let place = |path: &Value| {
        let confidences = path["cs"].as_array().unwrap().iter();
        let factors = confidences.map(|one| order.factor(one.as_f64().unwrap_or(1.0)));
        let worth = factors.fold(PathWorth::START, PathWorth::then);
        (worth, path["depth"].as_u64().unwrap() as usize)
    };
    let mut left: Vec<_> = paths.iter().map(|path| (place(path), path)).collect();
    let mut sorted = Vec::new();
    while !left.is_empty() {
        let first = (1..left.len()).fold(0, |first, at| {
            match order.compare(left[at].0, left[first].0).is_lt() {
                true => at,
                false => first,
            }
        });
        sorted.push(left.remove(first).1.clone());
    }
    sorted
}

/// The best paths are the first ones of the ordered list of all paths, how
/// ever many are asked for. By steps the very first is the one without a
/// number.
#[tokio::test]
async fn the_best_paths_are_the_first_of_all_paths() {
    let dir = TempDir::new();
    let backends = backends(&dir);
    let mut dice = Dice(0x0b57_ac1e);
    let (mut several, mut fewer) = (0, 0);
    for round in 0..150 {
        let graph = Graph::random(&mut dice);
        let memory = graph.dataset();
        let stores = if round % 5 == 0 { &backends[..] } else { &[] };
        for (_, backend) in stores {
            graph.seed(backend).await;
        }
        let directions = ["OUTBOUND", "INBOUND", "ANY"];
        let (first, second) = (dice.pick(&directions), dice.pick(&directions));
        let (min, max) = (dice.roll(2), 1 + dice.roll(9));
        for target in 0..=graph.vertices {
            let vars = json!({"a": format!("n/k{}", dice.roll(graph.vertices)),
                "b": format!("n/k{target}")});
            let query = |ends: &str, options: &str, filter: &str| {
                format!(
                    "FOR v, e, p IN {min}..{max} {first} {ends} rel, {second} cites
                     {options} {filter} RETURN {ROW}"
                )
            };
            let in_memory = |query: &str| {
                parse_and_execute(query, &memory, &binds(&vars))
                    .unwrap_or_else(|error| panic!("{query}: {error}"))
            };
            let all = in_memory(&query("@a", "", "FILTER v._id == @b"));
            for prefer in ["steps", "score"] {
                let k = 1 + dice.roll(8);
                let options = |k: usize| format!("OPTIONS {{ prefer: \"{prefer}\", k: {k} }}");
                let mut wanted = in_order(&all, prefer);
                if prefer == "steps" {
                    let alone = in_memory(&query("@a TO @b", "", ""));
                    wanted.retain(|path| !alone.contains(path));
                    wanted.splice(0..0, alone);
                }
                fewer += usize::from(wanted.len() < k);
                wanted.truncate(k);
                several += usize::from(wanted.len() > 1);
                let query = query("@a TO @b", &options(k), "");
                let context = format!("round {round}: {query} {vars} over {:?}", graph.edges);
                assert_eq!(in_memory(&query), wanted, "in memory, {context}");
                for (mode, backend) in stores {
                    let stored = rows(backend, &query, &vars).await.unwrap();
                    assert_eq!(stored, wanted, "{mode}, {context}");
                }
            }
        }
    }
    assert!(several > 300, "only {several} answers have several paths");
    assert!(fewer > 300, "only {fewer} answers have all there are");
}

/// Two edges and three of the same score, which multiplied step by step differ
/// in the last digit.
#[tokio::test]
async fn of_equal_scores_the_path_with_the_fewest_edges_is_found() {
    let dir = TempDir::new();
    let graph = Graph::of(4, &[(0, 1, 0.64), (1, 3, 0.512), (1, 2, 0.8), (2, 3, 0.8)]);
    let query = "FOR v, e, p IN 1..9 OUTBOUND \"n/k0\" TO \"n/k3\" rel
                 OPTIONS { prefer: \"score\" } RETURN p.depth";
    let found = parse_and_execute(query, &graph.dataset(), &HashMap::new());
    assert_eq!(found.unwrap(), [json!(2)], "in memory");
    for (mode, backend) in backends(&dir) {
        graph.seed(&backend).await;
        let found = rows(&backend, query, &json!({})).await;
        assert_eq!(found, Ok(vec![json!(2)]), "{mode}");
    }
}

/// Each row searches between its own two ends.
#[tokio::test]
async fn pairs_from_rows_give_what_each_pair_gives_alone() {
    let dir = TempDir::new();
    let backends = backends(&dir);
    let mut dice = Dice(0x00c0_ffee);
    for round in 0..8 {
        let graph = Graph::random(&mut dice);
        let memory = graph.dataset();
        for prefer in ["steps", "score"] {
            let search = |ends: &str| {
                format!(
                    "FOR v, e, p IN 0..9 OUTBOUND {ends} rel, ANY cites
                     OPTIONS {{ prefer: \"{prefer}\" }} RETURN {ROW}"
                )
            };
            let pairs = format!(
                "FOR a IN n FOR b IN n SORT a._key, b._key
                 RETURN ({})",
                search("a._id TO b._id")
            );
            let mut alone = Vec::new();
            for a in 0..graph.vertices {
                for b in 0..graph.vertices {
                    let query = search(&format!("\"n/k{a}\" TO \"n/k{b}\""));
                    let found = parse_and_execute(&query, &memory, &HashMap::new()).unwrap();
                    alone.push(json!(found));
                }
            }
            let context = format!("round {round}, {prefer}: {:?}", graph.edges);
            let found = parse_and_execute(&pairs, &memory, &HashMap::new()).unwrap();
            assert_eq!(found, alone, "in memory, {context}");
            for (mode, backend) in &backends {
                graph.seed(backend).await;
                let found = rows(backend, &pairs, &json!({})).await.unwrap();
                assert_eq!(found, alone, "{mode}, {context}");
            }
        }
    }
}

/// A neighbour of a hub, and a target many steps away: a traversal with a
/// filter is refused or finds nothing.
#[tokio::test]
async fn what_a_filter_could_not_answer_is_answered() {
    let dir = TempDir::new();
    let spokes: Vec<(usize, usize, f64)> = (0..10_001).map(|n| (0, 1 + n, 1.0)).collect();
    // From the last neighbour on a chain of 40.
    let chain = (0..40).map(|n| (10_001 + n, 10_002 + n, 1.0));
    let graph = Graph::of(1, &spokes.iter().copied().chain(chain).collect::<Vec<_>>());
    for (mode, backend) in backends(&dir) {
        graph.seed(&backend).await;
        for prefer in ["steps", "score"] {
            let to = |range: &str, target: usize| {
                format!(
                    "FOR v, e, p IN {range} OUTBOUND \"n/k0\" TO \"n/k{target}\" rel
                     OPTIONS {{ prefer: \"{prefer}\" }} RETURN p.depth"
                )
            };
            for (range, target, wanted) in [
                ("1..1", 7_777, vec![json!(1)]),
                ("1..12", 10_012, vec![json!(12)]),
                ("1..11", 10_012, vec![]),
                ("1..100", 10_041, vec![json!(41)]),
                // Not connected.
                ("1..100", 99_999, vec![]),
            ] {
                let found = rows(&backend, &to(range, target), &json!({})).await;
                assert_eq!(found, Ok(wanted), "{mode}, {prefer}: {range} to {target}");
            }
        }
    }
}

/// A traversal over one step hands `e.confidence >= x` to the store. With a
/// target that would choose another edge than the one the filter is about.
#[tokio::test]
async fn a_filter_is_applied_to_the_path_that_was_found() {
    let dir = TempDir::new();
    // Both count as 1 in the comparison, so the first is taken.
    let graph = Graph::of(2, &[(0, 1, 1.0), (0, 1, 1.5)]);
    let memory = graph.dataset();
    let backends = backends(&dir);
    for (_, backend) in &backends {
        graph.seed(backend).await;
    }
    let first = json!("e00000");
    for (options, filter, wanted) in [
        ("prefer: \"score\"", "e.confidence >= 1.2", vec![]),
        (
            "prefer: \"score\"",
            "e.confidence >= 1",
            vec![first.clone()],
        ),
        // By steps the product decides, as it does without a target.
        (
            "prefer: \"steps\"",
            "e.confidence >= 1.2",
            vec![json!("e00001")],
        ),
        ("prefer: \"steps\"", "e.confidence < 1.2", vec![]),
        (
            "minConfidence: 1.2, prefer: \"score\"",
            "true",
            vec![json!("e00001")],
        ),
    ] {
        for ends in ["\"n/k0\" TO \"n/k1\"", "a._id TO \"n/k1\""] {
            let query = format!(
                "FOR a IN n FILTER a._key == \"k0\" FOR v, e IN 1..1 OUTBOUND {ends} rel
                 OPTIONS {{ {options} }} FILTER {filter} RETURN e._key"
            );
            let found = parse_and_execute(&query, &memory, &HashMap::new()).unwrap();
            assert_eq!(found, wanted, "in memory: {query}");
            for (mode, backend) in &backends {
                let found = rows(backend, &query, &json!({})).await.unwrap();
                assert_eq!(found, wanted, "{mode}: {query}");
            }
        }
    }
}

#[tokio::test]
async fn a_write_after_a_target_changes_the_last_edge_or_the_target() {
    let dir = TempDir::new();
    let graph = Graph::of(4, &[(0, 1, 1.0), (1, 2, 1.0), (0, 3, 1.0), (3, 2, 0.5)]);
    for (mode, backend) in backends(&dir) {
        graph.seed(&backend).await;
        let vars = json!({"a": "n/k0", "b": "n/k2"});
        let edge = "FOR v, e IN 1..3 OUTBOUND @a TO @b rel
                    UPDATE e._key WITH { seen: true } IN rel RETURN NEW._key";
        let found = rows(&backend, edge, &vars).await;
        assert_eq!(found, Ok(vec![json!("e00001")]), "{mode}");
        let vertex = "FOR v IN 1..3 OUTBOUND @a TO @b rel REMOVE v._key IN n RETURN OLD._key";
        assert_eq!(
            rows(&backend, vertex, &vars).await,
            Ok(vec![json!("k2")]),
            "{mode}"
        );
        let seen = "FOR e IN rel FILTER e.seen RETURN e._key";
        assert_eq!(
            rows(&backend, seen, &json!({})).await,
            Ok(vec![json!("e00001")])
        );
    }
}
