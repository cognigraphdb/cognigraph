//! The paths a correlated traversal fetches are kept for every later row
//! and pass of the query, so each distinct start counts against the memory
//! budget once, when its paths arrive, with only the variables the query
//! names. Rows bind what is kept by pointer, so a repeated start costs a row
//! only its bindings. A nested traversal and the same one written flat are
//! held to the same budget.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-traversal-cache-budget-{}",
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

const MODES: [&str; 3] = ["memory", "resident", "paged"];
/// Text on each `links` edge and on the vertex `v/far`.
const PAD: u64 = 8192;
const DISTINCT: &str = r#"["v/a0", "v/a1", "v/a2", "v/a3"]"#;
const REPEATED: &str = r#"["v/a0", "v/a0", "v/a0", "v/a0"]"#;

/// `v/a0`..`v/a3` each with one padded edge to `v/b` through `links`, and
/// `v/hub` with four two-step paths that all end in the padded `v/far`
/// through `fan`.
async fn graph(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    let backend = match mode {
        "memory" => NativeBackend::new(),
        "resident" => NativeBackend::open(&path).unwrap(),
        _ => NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
            .unwrap(),
    };
    let pad = "p".repeat(PAD as usize);
    let mut vertices: Vec<Value> = ["b", "hub"].iter().map(|k| json!({"_key": k})).collect();
    vertices.push(json!({"_key": "far", "pad": pad}));
    for i in 0..4 {
        vertices.push(json!({"_key": format!("a{i}")}));
        vertices.push(json!({"_key": format!("m{i}")}));
    }
    backend
        .ensure_collection("v", CollectionType::Document)
        .await
        .unwrap();
    for vertex in vertices {
        backend.create_document("v", vertex).await.unwrap();
    }
    for name in ["links", "fan"] {
        backend
            .ensure_collection(name, CollectionType::Edge)
            .await
            .unwrap();
    }
    for i in 0..4 {
        for (collection, edge) in [
            (
                "links",
                json!({"_key": format!("e{i}"), "_from": format!("v/a{i}"), "_to": "v/b", "pad": pad}),
            ),
            (
                "fan",
                json!({"_key": format!("h{i}"), "_from": "v/hub", "_to": format!("v/m{i}")}),
            ),
            (
                "fan",
                json!({"_key": format!("t{i}"), "_from": format!("v/m{i}"), "_to": "v/far"}),
            ),
        ] {
            backend.create_edge(collection, edge).await.unwrap();
        }
    }
    backend
}

async fn run(
    backend: &NativeBackend,
    query: &str,
    max_memory_bytes: Option<u64>,
) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_options(
        query,
        backend,
        &HashMap::new(),
        QueryMode::ReadOnly,
        ExecutionBudget {
            max_memory_bytes,
            ..ExecutionBudget::unlimited()
        },
    )
    .await
}

/// The smallest memory budget `query` answers within: the most the meter
/// held at once.
async fn peak(backend: &NativeBackend, query: &str) -> u64 {
    let (mut refused, mut enough) = (0u64, 1 << 20);
    while enough - refused > 1 {
        let middle = refused + (enough - refused) / 2;
        match run(backend, query, Some(middle)).await {
            Ok(_) => enough = middle,
            Err(error) => {
                assert_eq!(error, ExecutionError::MemoryBudgetExceeded(middle));
                refused = middle;
            }
        }
    }
    enough
}

fn nested(starts: &str, variables: &str) -> String {
    format!(
        "FOR s IN {starts} LET t = (FOR {variables} IN 1..1 OUTBOUND s links RETURN v._key) RETURN t"
    )
}

fn flat(starts: &str, variables: &str) -> String {
    format!("FOR s IN {starts} FOR {variables} IN 1..1 OUTBOUND s links RETURN v._key")
}

#[tokio::test]
async fn distinct_starts_are_refused_past_the_budget_nested_or_flat() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = graph(&dir, mode).await;
        for (query, answer) in [
            (nested(DISTINCT, "v, e"), json!(["b"])),
            (flat(DISTINCT, "v, e"), json!("b")),
            (nested(DISTINCT, "v, e, p"), json!(["b"])),
            (flat(DISTINCT, "v, e, p"), json!("b")),
        ] {
            // Four edges of 8 KiB are kept; 16 KiB holds one.
            for small in [2048, 16 * 1024, 4 * PAD] {
                assert_eq!(
                    run(&backend, &query, Some(small)).await,
                    Err(ExecutionError::MemoryBudgetExceeded(small)),
                    "{mode}: {query}"
                );
            }
            for enough in [Some(1 << 20), None] {
                assert_eq!(
                    run(&backend, &query, enough).await,
                    Ok(vec![answer.clone(); 4]),
                    "{mode}: {query}"
                );
            }
            let explain = format!("EXPLAIN ANALYZE {query}");
            assert_eq!(
                run(&backend, &explain, Some(16 * 1024)).await,
                Err(ExecutionError::MemoryBudgetExceeded(16 * 1024)),
                "{mode}: {explain}"
            );
        }
    }
}

#[tokio::test]
async fn an_unnamed_edge_or_path_is_not_kept() {
    let dir = TempDir::new();
    let backend = graph(&dir, "memory").await;
    for make in [nested, flat] {
        let vertex = peak(&backend, &make(DISTINCT, "v")).await;
        let edge = peak(&backend, &make(DISTINCT, "v, e")).await;
        let path = peak(&backend, &make(DISTINCT, "v, e, p")).await;
        assert!(vertex < PAD, "vertices only: {vertex}");
        assert!(edge > 4 * PAD && edge < 6 * PAD, "with edges: {edge}");
        assert!(path > 8 * PAD && path < 12 * PAD, "with paths: {path}");
    }
}

#[tokio::test]
async fn a_repeated_start_is_kept_and_counted_once() {
    let dir = TempDir::new();
    let backend = graph(&dir, "memory").await;
    for make in [nested, flat] {
        let repeated = peak(&backend, &make(REPEATED, "v, e")).await;
        assert!(
            repeated > PAD && repeated < 2 * PAD,
            "{}: {repeated}",
            make(REPEATED, "v, e")
        );
    }
    // Another pass, for a document looked up from the traversal's answer,
    // reads the kept paths again and counts nothing more for them.
    let again = format!(
        "FOR s IN {REPEATED} LET t = (FOR v, e IN 1..1 OUTBOUND s links RETURN v._id) \
         LET d = DOCUMENT(FIRST(t)) RETURN d._key"
    );
    assert_eq!(run(&backend, &again, None).await, Ok(vec![json!("b"); 4]));
    let passes = peak(&backend, &again).await;
    assert!(passes > PAD && passes < 2 * PAD, "{passes}");
}

#[tokio::test]
async fn what_one_pass_fetched_stays_counted_while_later_passes_fetch_more() {
    let dir = TempDir::new();
    let backend = graph(&dir, "memory").await;
    // The second start is computed from what the first traversal found, so
    // the padded edge and the padded vertex are fetched by different passes
    // and are both held at the end: in the main body, and in LETs put off
    // until the rows are chosen.
    let second = |from: &str| format!("2..2 OUTBOUND CONCAT(\"v/hub\", SUBSTRING({from}, 1)) fan");
    for (query, answer) in [
        (
            format!(
                r#"FOR s IN ["v/a0"] FOR v, e IN 1..1 OUTBOUND s links
                   FOR w IN {} RETURN w._key"#,
                second("v._key")
            ),
            vec![json!("far"); 4],
        ),
        (
            format!(
                r#"FOR s IN ["v/a0"] LET t = (FOR v, e IN 1..1 OUTBOUND s links RETURN v._key)
                   LET u = (FOR k IN t FOR w IN {} RETURN w._key) SORT s LIMIT 1 RETURN u"#,
                second("k")
            ),
            vec![json!(["far", "far", "far", "far"])],
        ),
    ] {
        assert_eq!(run(&backend, &query, None).await, Ok(answer), "{query}");
        let held = peak(&backend, &query).await;
        assert!(held > 2 * PAD && held < 3 * PAD, "{query}: {held}");
    }
}

#[tokio::test]
async fn a_vertex_where_paths_of_one_traversal_meet_is_counted_once() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = graph(&dir, mode).await;
        for query in [
            r#"FOR s IN ["v/hub"] FOR v IN 2..2 OUTBOUND s fan RETURN v._key"#,
            r#"FOR s IN ["v/hub"] LET t = (FOR v IN 2..2 OUTBOUND s fan RETURN v._key) FOR k IN t RETURN k"#,
        ] {
            assert_eq!(
                run(&backend, query, None).await,
                Ok(vec![json!("far"); 4]),
                "{mode}: {query}"
            );
            let held = peak(&backend, query).await;
            assert!(held > PAD && held < 2 * PAD, "{mode}: {query}: {held}");
        }
    }
}

#[tokio::test]
async fn rows_see_the_same_vertex_edge_and_path_as_before() {
    let dir = TempDir::new();
    let backend = graph(&dir, "memory").await;
    let rows = run(
        &backend,
        r#"FOR s IN ["v/hub", 7, "v/hub"]
           FOR v, e, p IN 0..2 OUTBOUND s fan
           FILTER e == null OR e._key IN ["h1", "t1"]
           RETURN [v._key, e._key, p.depth, LENGTH(p.vertices)]"#,
        None,
    )
    .await
    .unwrap();
    let once = [
        json!(["hub", null, 0, 1]),
        json!(["m1", "h1", 1, 2]),
        json!(["far", "t1", 2, 3]),
    ];
    assert_eq!(rows, [once.clone(), once].concat());
}
