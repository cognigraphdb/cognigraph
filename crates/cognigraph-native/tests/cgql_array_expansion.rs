//! `list[*]` over stored documents, in every storage mode: what is read, what
//! a mutation writes, and what the store must not take it for.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let name = format!("cognigraph-array-expansion-{}", uuid::Uuid::new_v4());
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

const MODES: [&str; 3] = ["memory", "resident", "paged"];

/// `c` has an index on `tags.name`, which `d.tags[*].name` is not.
async fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    let backend = match mode {
        "memory" => NativeBackend::new(),
        "resident" => NativeBackend::open(&path).unwrap(),
        _ => NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
            .unwrap(),
    };
    for name in ["c", "out"] {
        let kind = CollectionType::Document;
        backend.ensure_collection(name, kind).await.unwrap();
    }
    let index = IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["tags.name".into()],
        unique: false,
        sparse: false,
        name: None,
    };
    backend.ensure_index("c", &index).await.unwrap();
    let docs = vec![
        json!({"_key": "field", "n": 1, "tags": {"name": "x"}}),
        json!({"_key": "list", "n": 2, "tags": [{"name": "x", "of": [1, 2]}, {"name": "y"}]}),
        json!({"_key": "none", "n": 3}),
        json!({"_key": "other", "n": 4, "tags": [{"name": "z"}], "text": "t".repeat(9000)}),
    ];
    backend.bulk_insert("c", docs).unwrap();
    backend
}

async fn run(
    backend: &NativeBackend,
    query: &str,
    binds: Value,
    budget: ExecutionBudget,
) -> Result<Vec<Value>, ExecutionError> {
    let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
    let mode = QueryMode::ReadWrite;
    parse_and_execute_backend_with_options(query, backend, &binds, mode, budget).await
}

async fn rows(backend: &NativeBackend, query: &str) -> Value {
    let budget = ExecutionBudget::unlimited();
    let rows = run(backend, query, json!({}), budget).await;
    Value::Array(rows.unwrap_or_else(|error| panic!("{query}: {error}")))
}

#[tokio::test]
async fn an_expansion_is_not_the_indexed_field_of_that_name() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        for (filter, expected) in [
            ("d.tags.name == \"x\"", json!(["field"])),
            ("d.tags[*].name == \"x\"", json!([])),
            ("d.tags[*].name == [\"x\", \"y\"]", json!(["list"])),
            ("[\"z\"] == d.tags[*].name", json!(["other"])),
            ("\"x\" IN d.tags[*].name", json!(["list"])),
            ("d.tags[*].name IN [\"x\", \"z\"]", json!([])),
            (
                "d.tags[*].name IN [[\"z\"], []]",
                json!(["field", "none", "other"]),
            ),
            ("d.tags[*].name != []", json!(["list", "other"])),
            ("LENGTH(d.tags[*].name) > 1", json!(["list"])),
            (
                "d.tags[*].name == [] AND d.tags.name == \"x\"",
                json!(["field"]),
            ),
            (
                "d.tags[*].name == [] OR d.tags.name == \"x\"",
                json!(["field", "none"]),
            ),
        ] {
            let query = format!("FOR d IN c FILTER {filter} SORT d._key RETURN d._key");
            assert_eq!(rows(&backend, &query).await, expected, "{mode}: {query}");
        }
        let plan = rows(
            &backend,
            "EXPLAIN FOR d IN c FILTER d.tags[*].name == \"x\" RETURN d.n",
        )
        .await;
        assert!(!plan.to_string().contains("tags.name"), "{plan}");
    }
}

/// Rows of one collection narrowed by a list from another one.
#[tokio::test]
async fn it_joins_as_the_subquery_does() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        let names = ["x", "y", "z", "x"].iter().enumerate();
        let docs =
            names.map(|(n, name)| json!({"_key": n.to_string(), "name": name, "names": [name]}));
        backend.bulk_insert("out", docs.collect()).unwrap();
        for filter in [
            "o.name IN d.tags[*].name",
            "o.names == d.tags[*].name",
            "o.name IN d.tags[*].name AND o.names == d.tags[*].name",
            "o.name == d.tags[*].name",
        ] {
            let query = format!(
                "FOR d IN c FOR o IN out FILTER {filter} SORT d._key, o._key RETURN [d._key, o._key]"
            );
            let subquery = "(FOR t IN (d.tags.name == null ? d.tags : []) RETURN t.name)";
            let expected = query.replace("d.tags[*].name", subquery);
            let found = rows(&backend, &query).await;
            assert_eq!(found, rows(&backend, &expected).await, "{mode}: {query}");
            let some = !filter.starts_with("o.name ==");
            assert_eq!(!found.as_array().unwrap().is_empty(), some, "{query}");
        }
    }
}

#[tokio::test]
async fn a_mutation_writes_what_it_gives() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        for (query, expected) in [
            (
                "INSERT { _key: \"i\", names: [{ n: 1 }, {}][*].n } INTO out RETURN NEW.names[*]",
                json!([[1, null]]),
            ),
            (
                "FOR d IN c INSERT { _key: d._key, names: d.tags[*].name } INTO out \
                 RETURN NEW.names",
                json!([[], ["x", "y"], [], ["z"]]),
            ),
            (
                "FOR d IN c FILTER \"x\" IN d.tags[*].name \
                 UPDATE d._key WITH { of: d.tags[*].of[*], first: (d.tags[*].name)[0] } IN c \
                 RETURN [NEW.of, NEW.first, OLD.tags[*].name, OLD.of[*]]",
                json!([[[[1, 2], []], "x", ["x", "y"], []]]),
            ),
            (
                "FOR d IN c FILTER d._key == \"other\" \
                 REPLACE d._key WITH { names: d.tags[*].name } IN c RETURN NEW.names",
                json!([["z"]]),
            ),
            (
                "UPSERT { _key: (@none[*].k)[0] } INSERT { _key: \"u\", l: [[1], [2]][*][0] } \
                 UPDATE {} IN out RETURN NEW.l",
                json!([[1, 2]]),
            ),
            (
                "UPSERT { _key: \"u\" } INSERT {} UPDATE { l: [1, 2][*] } IN out RETURN NEW.l",
                json!([[1, 2]]),
            ),
            (
                "FOR key IN [{ k: \"u\" }, { k: \"i\" }][*].k REMOVE key IN out RETURN OLD._key",
                json!(["u", "i"]),
            ),
        ] {
            let binds = match query.contains("@none") {
                true => json!({"none": [{"k": "nobody"}]}),
                false => json!({}),
            };
            let budget = ExecutionBudget::unlimited();
            let found = run(&backend, query, binds, budget).await;
            let found = found.unwrap_or_else(|error| panic!("{mode}: {query}: {error}"));
            assert_eq!(Value::Array(found), expected, "{mode}: {query}");
        }
        let kept = rows(&backend, "FOR o IN out SORT o._key RETURN o.names").await;
        assert_eq!(kept, json!([[], ["x", "y"], [], ["z"]]));
    }
}

/// Numbers count for nothing by themselves, the list they are put in does.
#[tokio::test]
async fn the_new_list_counts_against_the_memory_budget() {
    let backend = NativeBackend::new();
    let list = json!({ "list": vec![json!({"n": 1}); 50_000] });
    for (query, bytes) in [
        ("RETURN LENGTH(@list[*].n)", 1_600_048),
        ("LET all = @list[*].n RETURN LENGTH(all)", 3_200_096),
    ] {
        for (budget, fits) in [(bytes - 100, false), (bytes + 1_000, true)] {
            let budget = ExecutionBudget {
                max_memory_bytes: Some(budget),
                ..ExecutionBudget::unlimited()
            };
            let found = run(&backend, query, list.clone(), budget).await;
            match found {
                Ok(rows) => assert!(fits && rows == [json!(50_000)], "{query}: {budget:?}"),
                Err(ExecutionError::MemoryBudgetExceeded(_)) => assert!(!fits, "{query}"),
                Err(error) => panic!("{query}: {error}"),
            }
        }
    }
}

/// The index after `[*]` reads the row, not the element, so every pass over a
/// query has to see what it names.
#[tokio::test]
async fn an_index_after_it_is_read_like_any_other_part_of_the_query() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode).await;
        let docs = json!([
            {"_key": "p", "pairs": [["a", "b"], ["c", "d"]], "at": 0, "e": "e/1"},
            {"_key": "q", "pairs": [["a", "b"], ["c", "d"]], "at": 1, "e": "e/2"},
        ]);
        let Value::Array(docs) = docs else {
            unreachable!()
        };
        backend.bulk_insert("out", docs).unwrap();
        let kind = CollectionType::Edge;
        backend.ensure_collection("links", kind).await.unwrap();
        for (from, to) in [("out/p", "c/list"), ("out/q", "c/none")] {
            let edge = json!({"_from": from, "_to": to});
            backend.create_edge("links", edge).await.unwrap();
        }
        for (query, expected) in [
            // Fetched although nothing else reads it.
            (
                "FOR d IN out RETURN d.pairs[*][d.at]",
                json!([["a", "c"], ["b", "d"]]),
            ),
            (
                "FOR d IN out FILTER d.pairs[*][d.at] == [\"b\", \"d\"] RETURN d._key",
                json!(["q"]),
            ),
            // No value to look rows up by: it depends on the row looked for.
            (
                "FOR o IN out FOR d IN out FILTER d.at == LENGTH(o.pairs[*][d.at]) - 1 \
                 RETURN [o._key, d._key]",
                json!([["p", "q"], ["q", "q"]]),
            ),
            // The start of a traversal differs from row to row.
            (
                "FOR d IN out FOR v IN 1..1 OUTBOUND \
                 FIRST([[\"out/p\", \"out/q\"]][*][d.at]) links RETURN [d._key, v._key]",
                json!([["p", "list"], ["q", "none"]]),
            ),
            (
                "FOR d IN out UPDATE d._key WITH { at: 1 - d.at } IN out \
                 RETURN [[\"was 0\", \"was 1\"]][*][OLD.at]",
                json!([["was 0"], ["was 1"]]),
            ),
        ] {
            assert_eq!(rows(&backend, query).await, expected, "{mode}: {query}");
        }
    }
}

/// Neither its time nor its memory adds up over the elements.
#[tokio::test]
async fn an_index_after_it_is_computed_once() {
    let backend = NativeBackend::new();
    let kind = CollectionType::Document;
    backend.ensure_collection("big", kind).await.unwrap();
    let list: Vec<Value> = (0..5_000).map(|n| json!([[n]])).collect();
    let big: Vec<u32> = (0..10_000).collect();
    let doc = json!({"_key": "1", "list": list, "big": big});
    backend.bulk_insert("big", vec![doc]).unwrap();
    for (query, expected) in [
        (
            "SUM(FLATTEN(d.list[*][LENGTH(d.big) - 10000]))",
            json!(12_497_500.0),
        ),
        ("LENGTH(d.list[*][*][LENGTH(d.big) - 10000])", json!(5_000)),
    ] {
        let query = format!("FOR d IN big RETURN {query}");
        let rows = run(&backend, &query, json!({}), ExecutionBudget::default()).await;
        assert_eq!(rows.unwrap(), [expected], "{query}");
    }
}
