//! A `TEXT_SEARCH` source reads the hits of the backend's own text search, in
//! every storage mode, and the in-memory engine finds and scores the same
//! ones. LIMIT is the number of hits read only when nothing between the
//! search and LIMIT can drop or reorder rows, as for `VECTOR_SEARCH`.

use std::collections::HashMap;
use std::path::PathBuf;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, InMemoryDataset, QueryMode, parse_and_execute,
    parse_and_execute_backend, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("cognigraph-text-source-{}", uuid::Uuid::new_v4()));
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

const WORDS: [&str; 20] = [
    "graph",
    "Graph",
    "rust",
    "straße",
    "ΓΡΆΜΜΑ",
    "données",
    "x1",
    "fact",
    "fact",
    "of",
    "the",
    "THE",
    "2026",
    "граф",
    "ΣΟΦΟΣ",
    "σοφος",
    "İstanbul",
    "i\u{307}stanbul",
    "ISTANBUL",
    "kırmızı",
];

fn text(dice: &mut Dice) -> String {
    // Lengths on both sides of 40 words, where the stored length gets coarse.
    let words = [0, 1, 3, 9, 39, 41, 60, 150][dice.roll(8)];
    let mut out = String::new();
    for _ in 0..words {
        out.push_str(WORDS[dice.roll(WORDS.len())]);
        out.push_str([" ", ", ", "-", ". ", "\n"][dice.roll(5)]);
    }
    if dice.roll(6) == 0 {
        // 39 bytes are indexed, 40 are not.
        out.push_str(&"y".repeat(39 + dice.roll(2)));
    }
    out
}

fn docs(dice: &mut Dice, count: usize) -> Vec<Value> {
    (0..count)
        .map(|i| {
            let mut doc = json!({
                "_key": format!("k{i:03}"), "_id": format!("docs/k{i:03}"), "odd": i % 2 == 1,
                "embedding": [1.0, i as f64],
            });
            for field in ["title", "body"] {
                match dice.roll(8) {
                    0 => {}
                    1 => doc[field] = json!(7),
                    _ => doc[field] = json!(text(dice)),
                }
            }
            doc
        })
        .collect()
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

async fn seed(backend: &NativeBackend, docs: &[Value]) {
    backend
        .ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    let docs = docs
        .iter()
        .map(|doc| {
            let mut doc = doc.clone();
            doc.as_object_mut().unwrap().remove("_id");
            doc
        })
        .collect();
    backend.bulk_insert("docs", docs).unwrap();
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-5 * a.abs().max(b.abs())
}

/// `[key, score]` rows as pairs.
fn scored(rows: &[Value]) -> Vec<(String, f64)> {
    rows.iter()
        .map(|row| (row[0].as_str().unwrap().into(), row[1].as_f64().unwrap()))
        .collect()
}

fn binds(value: Value) -> HashMap<String, Value> {
    value.as_object().unwrap().clone().into_iter().collect()
}

#[tokio::test]
async fn both_engines_and_the_backends_own_search_agree() {
    let dir = TempDir::new();
    let mut dice = Dice(0x5eed_cafe);
    let documents = docs(&mut dice, 120);
    let dataset = InMemoryDataset::new().with_collection("docs", documents.clone());
    let query = "FOR d IN TEXT_SEARCH(docs, @q, @f) LIMIT @n RETURN [d._key, d._score]";
    let mut found = 0;
    for (mode, backend) in backends(&dir) {
        seed(&backend, &documents).await;
        for round in 0..60 {
            let words: Vec<&str> = (0..dice.roll(4))
                .map(|_| WORDS[dice.roll(WORDS.len())])
                .collect();
            let mut text = words.join([" ", "-", " / "][dice.roll(3)]);
            if dice.roll(5) == 0 {
                text = format!("{text} {}", "y".repeat(39 + dice.roll(2)));
            }
            let fields: Vec<String> = [vec!["title"], vec!["body"], vec!["title", "body"]]
                [dice.roll(3)]
            .iter()
            .map(|f| f.to_string())
            .collect();
            let limit = [1, 7, 50, 500][dice.roll(4)];
            let vars = binds(json!({"q": text, "f": fields, "n": limit}));
            let context = format!("{mode} round {round}: `{text}` in {fields:?}, {limit}");

            let native = scored(
                &parse_and_execute_backend(query, &backend, &vars)
                    .await
                    .unwrap_or_else(|e| panic!("{context}: {e}")),
            );
            let own: Vec<(String, f64)> = backend
                .text_search("docs", &text, &fields, limit)
                .await
                .unwrap()
                .into_iter()
                .map(|hit| (hit.document["_key"].as_str().unwrap().into(), hit.score))
                .collect();
            assert_eq!(native, own, "{context}");

            // The two engines add the terms of a score in different orders,
            // so the last digits, and the order of hits that differ only
            // there, may vary.
            let all = binds(json!({"q": text, "f": fields, "n": 500}));
            let memory = scored(&parse_and_execute(query, &dataset, &vars).unwrap());
            let scores: HashMap<String, f64> = scored(
                &parse_and_execute_backend(query, &backend, &all)
                    .await
                    .unwrap(),
            )
            .into_iter()
            .collect();
            assert_eq!(memory.len(), native.len(), "{context}");
            for ((key, score), (_, wanted)) in memory.iter().zip(&native) {
                assert!(close(*score, *wanted), "{context}: {score} {wanted}");
                assert!(close(*score, scores[key]), "{context}: {key}");
            }
            found += native.len();
        }
    }
    assert!(found > 2_000, "the queries found {found} hits only");
}

/// 150 documents, each a better match than the next.
fn ranked() -> Vec<Value> {
    (0..150)
        .map(|i| {
            json!({"_key": format!("k{i:03}"), "_id": format!("docs/k{i:03}"), "odd": i % 2 == 1,
                   "rank": 150 - i, "embedding": [1.0, 0.5],
                   "body": format!("{}{}", "hit ".repeat(151 - i), "miss ".repeat(i))})
        })
        .collect()
}

#[tokio::test]
async fn limit_is_the_number_of_hits_read_only_when_nothing_comes_between() {
    let dataset = InMemoryDataset::new().with_collection("docs", ranked());
    let backend = NativeBackend::new();
    seed(&backend, &ranked()).await;
    let expected = |from: usize, step: usize, count: usize| -> Vec<Value> {
        (0..count)
            .map(|n| json!(format!("k{:03}", from + n * step)))
            .collect()
    };
    for (rest, wanted) in [
        ("RETURN d._key", expected(0, 1, 100)),
        ("LIMIT 130 RETURN d._key", expected(0, 1, 130)),
        (
            "FILTER d._score > 0 LIMIT 130 RETURN d._key",
            expected(0, 1, 130),
        ),
        ("FILTER d.odd LIMIT 10 RETURN d._key", expected(1, 2, 10)),
        ("FILTER d.odd LIMIT 120 RETURN d._key", expected(1, 2, 60)),
        (
            "SORT d.rank ASC LIMIT 2 RETURN d._key",
            vec![json!("k099"), json!("k098")],
        ),
        ("COLLECT WITH COUNT INTO n RETURN n", vec![json!(100)]),
    ] {
        let query = format!("FOR d IN TEXT_SEARCH(docs, \"hit\", [\"body\"]) {rest}");
        let memory = parse_and_execute(&query, &dataset, &HashMap::new()).unwrap();
        assert_eq!(memory, wanted, "in memory: {rest}");
        let native = parse_and_execute_backend(&query, &backend, &HashMap::new())
            .await
            .unwrap();
        assert_eq!(native, wanted, "native: {rest}");
    }
}

#[tokio::test]
async fn budgets_cover_the_hits_and_no_vector_is_returned() {
    let backend = NativeBackend::new();
    seed(&backend, &ranked()).await;
    let search = "FOR d IN TEXT_SEARCH(docs, \"hit\", [\"body\"])";
    let run = |rest: &str, budget| {
        let query = format!("{search} {rest}");
        let none = HashMap::new();
        let backend = &backend;
        async move {
            parse_and_execute_backend_with_options(
                &query,
                backend,
                &none,
                QueryMode::ReadOnly,
                budget,
            )
            .await
        }
    };
    let rows = run("RETURN d", ExecutionBudget::unlimited()).await.unwrap();
    assert_eq!(rows.len(), 100);
    for row in &rows {
        assert!(
            row.get("embedding").is_none() && row["_score"].is_f64(),
            "{row}"
        );
    }
    let refused = run(
        "RETURN d",
        ExecutionBudget {
            max_source_rows: Some(99),
            ..ExecutionBudget::unlimited()
        },
    );
    assert_eq!(refused.await, Err(ExecutionError::RowBudgetExceeded(99)));
    // A count keeps one number, so only the hits themselves can exceed this.
    let count = "COLLECT WITH COUNT INTO n RETURN n";
    let refused = run(
        count,
        ExecutionBudget {
            max_memory_bytes: Some(20_000),
            ..ExecutionBudget::unlimited()
        },
    );
    assert_eq!(
        refused.await,
        Err(ExecutionError::MemoryBudgetExceeded(20_000))
    );
}

#[tokio::test]
async fn hits_can_drive_a_mutation() {
    let backend = NativeBackend::new();
    seed(&backend, &ranked()[..3]).await;
    let run = async |query: &str| {
        parse_and_execute_backend_with_options(
            query,
            &backend,
            &HashMap::new(),
            QueryMode::ReadWrite,
            ExecutionBudget::unlimited(),
        )
        .await
        .unwrap()
    };
    run("FOR d IN TEXT_SEARCH(docs, \"miss\", [\"body\"]) UPDATE d._key WITH { seen: true } IN docs")
        .await;
    assert_eq!(
        run("FOR d IN docs FILTER d.seen RETURN [d._key, HAS(d, \"_score\")]").await,
        [json!(["k001", false]), json!(["k002", false])]
    );
    // The index follows the write.
    run("UPDATE \"k000\" WITH { body: \"renamed\" } IN docs").await;
    assert_eq!(
        run("FOR d IN TEXT_SEARCH(docs, \"renamed\", [\"body\"]) RETURN d._key").await,
        [json!("k000")]
    );
}

#[tokio::test]
async fn both_engines_refuse_the_same_input_in_the_same_words() {
    let dataset = InMemoryDataset::new().with_collection("docs", ranked());
    let backend = NativeBackend::new();
    seed(&backend, &ranked()).await;
    let query = "FOR d IN TEXT_SEARCH(docs, @q, @f) RETURN d";
    for (text, fields) in [
        (json!("hit"), json!(["_key"])),
        (json!("hit"), json!(["_key_rank"])),
        (json!("hit"), json!(["body", "body"])),
        (json!("hit"), json!([""])),
        (json!("hit"), json!(["-body"])),
        (json!("hit"), json!([])),
        (json!("hit"), json!("body")),
        (json!(1), json!(["body"])),
    ] {
        let vars = binds(json!({"q": text, "f": fields}));
        let memory = parse_and_execute(query, &dataset, &vars).unwrap_err();
        let native = parse_and_execute_backend(query, &backend, &vars)
            .await
            .unwrap_err();
        assert_eq!(memory.to_string(), native.to_string(), "{text} {fields}");
        assert!(
            native.to_string().contains("text search field")
                || native.to_string().contains("array of field names"),
            "{text} {fields}: {native}"
        );
    }
}
