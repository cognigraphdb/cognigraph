//! A CGQL traversal with `OPTIONS { minConfidence, uniqueVertices }` returns
//! the same rows from the in-memory engine and from every storage mode, and
//! those are the ones the list of all paths says they should be.

use std::collections::{BTreeMap, HashMap};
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
        let path = std::env::temp_dir().join(format!(
            "cognigraph-traversal-options-{}",
            uuid::Uuid::new_v4()
        ));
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

fn edge(number: usize, from: usize, to: usize, confidence: Option<Value>) -> Value {
    let mut edge = json!({"_key": format!("e{number:05}"),
        "_from": format!("n/k{from}"), "_to": format!("n/k{to}")});
    if let Some(confidence) = confidence {
        edge["confidence"] = confidence;
    }
    edge
}

async fn seed(backend: &NativeBackend, vertices: usize, edges: &[Value]) {
    for (name, kind) in [
        ("n", CollectionType::Document),
        ("rel", CollectionType::Edge),
    ] {
        backend.drop_collection(name).await.ok();
        backend.ensure_collection(name, kind).await.unwrap();
    }
    let docs = (0..vertices).map(|i| json!({"_key": format!("k{i}")}));
    backend.bulk_insert("n", docs.collect()).unwrap();
    backend.bulk_insert("rel", edges.to_vec()).unwrap();
}

/// The same graph for the in-memory engine, its edges in another order.
fn dataset(vertices: usize, edges: &[Value]) -> InMemoryDataset {
    let docs = (0..vertices).map(|i| json!({"_key": format!("k{i}"), "_id": format!("n/k{i}")}));
    let edges = edges.iter().rev().map(|edge| {
        let mut edge = edge.clone();
        edge["_id"] = json!(format!("rel/{}", edge["_key"].as_str().unwrap()));
        edge
    });
    InMemoryDataset::new()
        .with_collection("n", docs.collect())
        .with_collection("rel", edges.collect())
}

fn binds(value: Value) -> HashMap<String, Value> {
    value.as_object().unwrap().clone().into_iter().collect()
}

async fn rows(backend: &NativeBackend, query: &str, vars: &Value) -> Result<Vec<Value>, String> {
    parse_and_execute_backend_with_mode(query, backend, &binds(vars.clone()), QueryMode::ReadWrite)
        .await
        .map_err(|error| error.to_string())
}

const PATH: &str = "{ v: v._id, e: e._key, depth: p.depth, score: p.score,
     vs: (FOR x IN p.vertices RETURN x._id), es: (FOR x IN p.edges RETURN x._key),
     cs: (FOR x IN p.edges RETURN x.confidence) }";

/// The one path per vertex that `global` keeps, chosen from all of them.
fn best_of(paths: &[Value], least: usize) -> BTreeMap<String, (u64, f64)> {
    let mut kept: BTreeMap<String, (u64, f64)> = BTreeMap::new();
    for path in paths {
        let found = (
            path["depth"].as_u64().unwrap(),
            path["score"].as_f64().unwrap(),
        );
        kept.entry(path["v"].as_str().unwrap().to_string())
            .and_modify(|kept| {
                if found.0 < kept.0 || found.0 == kept.0 && found.1 > kept.1 {
                    *kept = found;
                }
            })
            .or_insert(found);
    }
    kept.retain(|_, (depth, _)| *depth >= least as u64);
    kept
}

#[tokio::test]
async fn both_engines_agree_with_the_list_of_all_paths() {
    let dir = TempDir::new();
    let backends = backends(&dir);
    let mut dice = Dice(0xfeed_beef);
    let mut compared = 0;
    for round in 0..150 {
        let vertices = 2 + dice.roll(6);
        let edges: Vec<Value> = (0..dice.roll(14))
            .map(|number| {
                let confidence = match dice.roll(6) {
                    0 => None,
                    1 => Some(json!("0.1")),
                    2 => Some(Value::Null),
                    _ => Some(json!(dice.roll(11) as f64 / 10.0)),
                };
                // Self-loops, parallel edges and an end without a document.
                edge(
                    number,
                    dice.roll(vertices),
                    dice.roll(vertices + 1),
                    confidence,
                )
            })
            .collect();
        let memory = dataset(vertices, &edges);
        let direction = ["OUTBOUND", "INBOUND", "ANY"][dice.roll(3)];
        let min = dice.roll(3);
        let max = min + dice.roll(4);
        let least = dice.roll(11) as f64 / 10.0;
        let vars = json!({"start": format!("n/k{}", dice.roll(vertices)), "least": least});

        let all = format!(
            "FOR v, e, p IN 0..{max} {direction} @start rel
             FILTER @least >= 0 RETURN {PATH}"
        );
        let every = parse_and_execute(&all, &memory, &binds(vars.clone())).unwrap();
        let strong: Vec<Value> = every
            .into_iter()
            .filter(|path| {
                let confidences = path["cs"].as_array().unwrap();
                confidences
                    .iter()
                    .all(|c| c.as_f64().unwrap_or(1.0) >= least)
            })
            .collect();

        for unique in ["path", "global"] {
            let query = format!(
                "FOR v, e, p IN {min}..{max} {direction} @start rel
                 OPTIONS {{ minConfidence: @least, uniqueVertices: \"{unique}\" }} RETURN {PATH}"
            );
            let context = format!("round {round}: {query} {vars} over {edges:?}");
            let found = parse_and_execute(&query, &memory, &binds(vars.clone()))
                .unwrap_or_else(|error| panic!("{context}: {error}"));
            if unique == "path" {
                let wanted: Vec<&Value> = strong
                    .iter()
                    .filter(|path| path["depth"].as_u64().unwrap() >= min as u64)
                    .collect();
                assert_eq!(found.iter().collect::<Vec<_>>(), wanted, "{context}");
            } else {
                let kept: BTreeMap<String, (u64, f64)> = found
                    .iter()
                    .map(|path| {
                        let score = path["score"].as_f64().unwrap();
                        let vertex = path["v"].as_str().unwrap().to_string();
                        (vertex, (path["depth"].as_u64().unwrap(), score))
                    })
                    .collect();
                assert_eq!(kept.len(), found.len(), "a vertex twice, {context}");
                assert_eq!(kept, best_of(&strong, min), "{context}");
            }
            compared += found.len();
        }
    }
    assert!(compared > 500, "only {compared} rows were compared");

    // The stores get the same graphs, one per round, and give the same rows.
    let mut dice = Dice(0x0dd_ba11);
    for round in 0..12 {
        let vertices = 3 + dice.roll(5);
        let edges: Vec<Value> = (0..4 + dice.roll(14))
            .map(|number| {
                let confidence = (dice.roll(4) > 0).then(|| json!(dice.roll(11) as f64 / 10.0));
                edge(number, dice.roll(vertices), dice.roll(vertices), confidence)
            })
            .collect();
        let memory = dataset(vertices, &edges);
        for (mode, backend) in &backends {
            seed(backend, vertices, &edges).await;
            for direction in ["OUTBOUND", "INBOUND", "ANY"] {
                for unique in ["path", "global"] {
                    // From a constant, from every row of a collection, and at
                    // depth one with a filter that the store applies itself.
                    for (source, filter) in [
                        (r#"FOR v, e, p IN 0..4 @ "n/k0""#, ""),
                        ("FOR s IN n FOR v, e, p IN 1..3 @ s._id", ""),
                        (
                            "FOR s IN n FOR v, e, p IN 1..1 @ s._id",
                            "FILTER e.confidence >= 0.6",
                        ),
                        (
                            r#"FOR v, e, p IN 1..1 @ "n/k0""#,
                            "FILTER e.confidence >= 0.2",
                        ),
                    ] {
                        let query = format!(
                            "{} rel OPTIONS {{ minConfidence: 0.4, uniqueVertices: \"{unique}\" }}
                             {filter} RETURN {PATH}",
                            source.replace('@', direction)
                        );
                        let wanted = parse_and_execute(&query, &memory, &HashMap::new()).unwrap();
                        let found = rows(backend, &query, &json!({})).await.unwrap();
                        assert_eq!(found, wanted, "{mode} round {round}: {query}");
                    }
                }
            }
        }
    }
}

/// `count` vertices, each linked to all the others.
fn dense(count: usize) -> Vec<Value> {
    let pairs = (0..count).flat_map(|a| (0..count).map(move |b| (a, b)));
    pairs
        .filter(|(a, b)| a != b)
        .enumerate()
        .map(|(number, (a, b))| edge(number, a, b, None))
        .collect()
}

#[tokio::test]
async fn a_dense_graph_returns_each_vertex_once() {
    let dir = TempDir::new();
    let every_path = r#"FOR v IN 1..5 OUTBOUND "n/k0" rel RETURN DISTINCT v._key"#;
    let each_vertex = r#"FOR v IN 1..5 OUTBOUND "n/k0" rel
                         OPTIONS { uniqueVertices: "global" } RETURN v._key"#;
    for (mode, backend) in backends(&dir) {
        seed(&backend, 12, &dense(12)).await;
        let refused = rows(&backend, every_path, &json!({})).await.unwrap_err();
        assert!(
            refused.contains("expands more than 10000 paths"),
            "{mode}: {refused}"
        );
        assert!(
            refused.contains(r#"uniqueVertices: "global""#),
            "{mode}: {refused}"
        );
        let found = rows(&backend, each_vertex, &json!({})).await.unwrap();
        assert_eq!(found.len(), 11, "{mode}");

        // The deepest range, over 22,350 edges.
        seed(&backend, 150, &dense(150)).await;
        let started = std::time::Instant::now();
        let query = each_vertex.replace("1..5", "1..10");
        let found = rows(&backend, &query, &json!({})).await.unwrap();
        assert_eq!(found.len(), 149, "{mode}");
        assert!(
            started.elapsed().as_secs() < 20,
            "{mode}: {:?}",
            started.elapsed()
        );
    }
}

#[tokio::test]
async fn the_limit_counts_vertices_and_advises_only_what_would_help() {
    let backend = NativeBackend::new();
    // One vertex too many, each reached by two parallel edges.
    let spokes = MAX_TRAVERSAL_PATHS + 1;
    let edges: Vec<Value> = (0..2 * spokes)
        .map(|number| edge(number, 0, 1 + number % spokes, None))
        .collect();
    seed(&backend, 1, &edges).await;
    let query = r#"FOR v IN 1..1 OUTBOUND "n/k0" rel OPTIONS { uniqueVertices: "global" }
                   COLLECT WITH COUNT INTO n RETURN n"#;
    let refused = rows(&backend, query, &json!({})).await.unwrap_err();
    assert!(
        refused.contains("expands more than 10000 paths"),
        "{refused}"
    );
    for not_possible in ["uniqueVertices", "depth", "direction"] {
        assert!(!refused.contains(not_possible), "{not_possible}: {refused}");
    }
    assert!(refused.contains("minimum confidence"), "{refused}");

    backend.delete_document("rel", "e00000").await.unwrap();
    backend
        .delete_document("rel", &format!("e{spokes:05}"))
        .await
        .unwrap();
    assert_eq!(
        rows(&backend, query, &json!({})).await.unwrap(),
        [json!(MAX_TRAVERSAL_PATHS)]
    );
}

#[tokio::test]
async fn a_mutation_reads_through_the_options() {
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        seed(&backend, 12, &dense(12)).await;
        let query = r#"FOR v IN 1..5 OUTBOUND "n/k0" rel OPTIONS { uniqueVertices: "global" }
                       UPDATE v._key WITH { seen: true } IN n RETURN NEW._key"#;
        let found = rows(&backend, query, &json!({})).await.unwrap();
        assert_eq!(found.len(), 11, "{mode}");
        let seen = "FOR d IN n FILTER d.seen COLLECT WITH COUNT INTO n RETURN n";
        assert_eq!(
            rows(&backend, seen, &json!({})).await.unwrap(),
            [json!(11)],
            "{mode}"
        );
    }
}

/// Equal paths: the one that continues the kept path of the vertex before it,
/// and of several such the one over the vertex that was reached first.
#[tokio::test]
async fn equal_paths_leave_nothing_open() {
    let link = |number, from, to, confidence: f64| edge(number, from, to, Some(json!(confidence)));
    let edges = [
        // An edge of zero makes the scores of all paths over it equal.
        link(1, 0, 1, 0.5),
        link(2, 0, 1, 0.9),
        link(3, 1, 3, 0.0),
        // Vertex 1 was reached before vertex 2, though its best edge comes
        // after the one to vertex 2 there, and the edge onwards too.
        link(4, 0, 2, 0.9),
        link(5, 0, 1, 0.95),
        link(6, 0, 2, 0.95),
        link(7, 2, 4, 0.5),
        link(8, 1, 4, 0.5),
    ];
    let query = r#"FOR v, e, p IN 1..2 OUTBOUND "n/k0" rel OPTIONS { uniqueVertices: "global" }
         SORT v._key RETURN [v._key, (FOR x IN p.edges RETURN x._key)]"#;
    let wanted = json!([
        ["k1", ["e00005"]],
        ["k2", ["e00006"]],
        ["k3", ["e00005", "e00003"]],
        ["k4", ["e00005", "e00008"]],
    ]);
    let memory = parse_and_execute(query, &dataset(5, &edges), &HashMap::new()).unwrap();
    assert_eq!(json!(memory), wanted, "in memory");
    let dir = TempDir::new();
    for (mode, backend) in backends(&dir) {
        seed(&backend, 5, &edges).await;
        let found = rows(&backend, query, &json!({})).await.unwrap();
        assert_eq!(json!(found), wanted, "{mode}");
    }
}
