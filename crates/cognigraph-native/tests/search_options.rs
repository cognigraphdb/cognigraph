//! `OPTIONS { k, model, filter }` on `VECTOR_SEARCH` and `OPTIONS { k }` on
//! `TEXT_SEARCH` return the same rows from the in-memory engine and from
//! every storage mode, before and after a restart, and those are the rows a
//! plain sort of every document says they should be.

use std::collections::HashMap;
use std::path::PathBuf;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    InMemoryDataset, QueryMode, parse_and_execute, parse_and_execute_backend_with_mode,
};
use serde_json::{Value, json};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-search-options-{}",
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

const PERSISTENT: [(&str, VectorMode, StorageMode); 3] = [
    ("embedded", VectorMode::Embedded, StorageMode::Resident),
    ("sidecar", VectorMode::Sidecar, StorageMode::Resident),
    ("paged", VectorMode::Sidecar, StorageMode::Paged),
];

fn open(dir: &TempDir) -> Vec<(&'static str, NativeBackend)> {
    PERSISTENT
        .map(|(name, vector, storage)| {
            let path = dir.0.join(format!("{name}.redb"));
            let backend = NativeBackend::open_with_modes(path, vector, storage, 1 << 20);
            (name, backend.unwrap())
        })
        .into()
}

const DOCS: usize = 1_200;
const LANGS: [&str; 4] = ["en", "de", "fr", "el"];
const MODELS: [&str; 3] = ["small", "large", ""];

/// The angle grows with the number, so document `i` is the `i`-th nearest to
/// `[1, 0]`. Greek is rare and far away, and one in eleven has no language.
fn doc(i: usize) -> Value {
    let angle = i as f64 / DOCS as f64;
    let lang = if i >= DOCS - 6 { 3 } else { i * 7 % 3 };
    let mut doc = json!({"_key": format!("d{i:04}"), "n": i, "lang": LANGS[lang],
        "model_name": MODELS[i * 5 % 7 % 3], "at": {"year": 1990 + i % 37},
        "text": format!("{} word{}", "tea ".repeat(1 + i % 5), i % 7),
        "embedding": [angle.cos(), angle.sin()]});
    if i.is_multiple_of(11) && i < DOCS - 6 {
        doc.as_object_mut().unwrap().remove("lang");
    }
    doc
}

async fn fill(backend: &NativeBackend, docs: Vec<Value>) {
    backend
        .ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    backend.bulk_insert("docs", docs).unwrap();
}

fn binds(value: Value) -> HashMap<String, Value> {
    value.as_object().unwrap().clone().into_iter().collect()
}

async fn ask(backend: &NativeBackend, query: &str, with: &Value) -> Vec<Value> {
    parse_and_execute_backend_with_mode(query, backend, &binds(with.clone()), QueryMode::ReadOnly)
        .await
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

type Passes = fn(&Value) -> bool;

/// Filters as a query writes them, and as this test decides them.
const FILTERS: [(&str, Passes); 7] = [
    ("", |_| true),
    (r#"d.lang == "el""#, |d| d["lang"] == "el"),
    (r#"d.lang == @lang AND d.n > 40"#, |d| {
        d["lang"] == "de" && d["n"].as_u64() > Some(40)
    }),
    ("d.lang == null", |d| d.get("lang").is_none()),
    ("d.at.year IN [1991, 2001.0, \"x\"]", |d| {
        [1991, 2001].contains(&d["at"]["year"].as_u64().unwrap())
    }),
    ("2020 <= d.at.year AND d.lang != \"en\"", |d| {
        d["at"]["year"].as_u64() >= Some(2020) && d["lang"] != "en"
    }),
    ("d.n < 0", |_| false),
];

/// The numbers of the first `k` that pass, nearest first.
fn wanted(model: Option<&str>, passes: Passes, k: usize) -> Vec<Value> {
    let docs = (0..DOCS).map(doc);
    let docs = docs.filter(|d| model.is_none_or(|model| d["model_name"] == model) && passes(d));
    docs.take(k).map(|d| d["n"].clone()).collect()
}

/// Every filter with every model and several K; the query and its binds.
fn searches() -> Vec<(String, Value, Vec<Value>)> {
    let mut searches = Vec::new();
    for (filter, passes) in FILTERS {
        for model in [None, Some("small"), Some(""), Some("other")] {
            for k in [1, 5, 60, 700, 10_000] {
                let mut options = vec!["k: @k".to_string()];
                let mut with = json!({"v": [1, 0], "k": k});
                if let Some(model) = model {
                    options.push("model: @model".into());
                    with["model"] = json!(model);
                }
                if !filter.is_empty() {
                    options.push(format!("filter: {filter}"));
                }
                if filter.contains("@lang") {
                    with["lang"] = json!("de");
                }
                let query = format!(
                    "FOR d IN VECTOR_SEARCH(docs, @v) OPTIONS {{ {} }} RETURN d.n",
                    options.join(", ")
                );
                searches.push((query, with, wanted(model, passes, k)));
            }
        }
    }
    searches
}

async fn check(name: &str, backend: &NativeBackend) {
    for (query, with, wanted) in searches() {
        let rows = ask(backend, &query, &with).await;
        assert_eq!(rows, wanted, "{name}: {query} with {with}");
    }
}

#[tokio::test]
async fn every_engine_and_mode_takes_the_nearest_that_pass() {
    let docs: Vec<Value> = (0..DOCS).map(doc).collect();
    let data = InMemoryDataset::new().with_collection("docs", docs.clone());
    for (query, with, wanted) in searches() {
        let rows = parse_and_execute(&query, &data, &binds(with.clone())).unwrap();
        assert_eq!(rows, wanted, "in memory: {query} with {with}");
    }
    let memory = NativeBackend::new();
    fill(&memory, docs.clone()).await;
    check("memory", &memory).await;

    let dir = TempDir::new();
    let backends = open(&dir);
    for (name, backend) in &backends {
        // Half of them before the first search and half after it, so that a
        // sidecar holds some in its file and some beside it.
        let (first, second) = docs.split_at(DOCS / 2);
        fill(backend, second.to_vec()).await;
        let query = "FOR d IN VECTOR_SEARCH(docs, [1, 0]) RETURN d.n";
        assert_eq!(ask(backend, query, &json!({})).await.len(), 100);
        fill(backend, first.to_vec()).await;
        check(name, backend).await;
    }
    drop(backends);
    for (name, backend) in open(&dir) {
        check(&format!("{name}, reopened"), &backend).await;
        // An index on the field answers the same.
        let index = IndexDef {
            fields: vec!["lang".into()],
            unique: false,
            sparse: false,
            index_type: IndexType::Persistent,
            name: None,
        };
        backend.ensure_index("docs", &index).await.unwrap();
        check(&format!("{name}, indexed"), &backend).await;
    }
}

#[tokio::test]
async fn the_far_away_language_is_found_with_k_and_with_a_filter() {
    let dir = TempDir::new();
    let mut backends = open(&dir);
    backends.push(("memory", NativeBackend::new()));
    let docs: Vec<Value> = (0..300)
        .map(|i| {
            let angle = f64::from(i) / 300.0;
            json!({"_key": format!("d{i:03}"), "lang": if i >= 290 { "de" } else { "en" },
                "embedding": [angle.cos(), angle.sin()]})
        })
        .collect();
    for (name, backend) in &backends {
        fill(backend, docs.clone()).await;
        let rows = async |options: &str, rest: &str| {
            let query =
                format!("FOR d IN VECTOR_SEARCH(docs, [1, 0]) {options} {rest} RETURN d._key");
            ask(backend, &query, &json!({})).await
        };
        let german = r#"FILTER d.lang == "de" LIMIT 10"#;
        assert_eq!(rows("", german).await, Vec::<Value>::new(), "{name}");
        assert_eq!(rows("OPTIONS { k: 300 }", german).await.len(), 10, "{name}");
        let found = rows(r#"OPTIONS { filter: d.lang == "de" }"#, "LIMIT 3").await;
        assert_eq!(found, ["d290", "d291", "d292"], "{name}");
    }
}

#[tokio::test]
async fn a_text_search_reads_k_hits_in_every_mode() {
    let docs: Vec<Value> = (0..DOCS).map(doc).collect();
    let data = InMemoryDataset::new().with_collection("docs", docs.clone());
    let query = r#"FOR d IN TEXT_SEARCH(docs, "tea", ["text"]) OPTIONS { k: @k }
        COLLECT WITH COUNT INTO hits RETURN hits"#;
    let dir = TempDir::new();
    let mut backends = open(&dir);
    backends.push(("memory", NativeBackend::new()));
    for (name, backend) in &backends {
        fill(backend, docs.clone()).await;
        for (k, hits) in [(1, 1), (99, 99), (101, 101), (1_100, 1_100), (10_000, DOCS)] {
            let with = json!({"k": k});
            let wanted = vec![json!(hits)];
            assert_eq!(ask(backend, query, &with).await, wanted, "{name} {k}");
            let rows = parse_and_execute(query, &data, &binds(with)).unwrap();
            assert_eq!(rows, wanted, "in memory {k}");
        }
    }
}

/// A collection that does not exist, and one that holds no vector.
#[tokio::test]
async fn a_filter_changes_no_refusal() {
    let dir = TempDir::new();
    for (name, backend) in open(&dir) {
        let query = "FOR d IN VECTOR_SEARCH(docs, @v) OPTIONS { filter: d.n == 1 } RETURN d";
        let run = async |v: Value| {
            let with = binds(json!({"v": v}));
            parse_and_execute_backend_with_mode(query, &backend, &with, QueryMode::ReadOnly)
                .await
                .map_err(|e| e.to_string())
        };
        let refused = run(json!([1, 0])).await.unwrap_err();
        assert!(refused.contains("docs"), "{name}: {refused}");
        backend
            .ensure_collection("docs", CollectionType::Document)
            .await
            .unwrap();
        assert_eq!(run(json!([1, 0])).await.unwrap(), Vec::<Value>::new());
        backend
            .create_document(
                "docs",
                json!({"_key": "a", "n": 2, "embedding": [1.0, 0.0, 0.0]}),
            )
            .await
            .unwrap();
        // The length is checked although nothing passes.
        let refused = run(json!([1, 0])).await.unwrap_err();
        assert!(refused.contains('3'), "{name}: {refused}");
        assert_eq!(run(json!([1, 0, 0])).await.unwrap(), Vec::<Value>::new());
    }
}
