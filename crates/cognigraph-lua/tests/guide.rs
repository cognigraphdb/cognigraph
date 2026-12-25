//! Every script of the Lua guide does what the guide says.
//!
//! A first line `-- params: JSON` is what the script is given, a last line
//! `-- => JSON` is its answer, and `-- => error: text` a part of its error.

#[path = "support/mod.rs"]
mod support;

use std::collections::BTreeSet;
use std::sync::Arc;

use cognigraph_core::{BatchOp, CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use support::Host;

const GUIDE: &str = include_str!("../../../docs/examples/lua-scripting.md");

struct Example {
    /// The line of the guide that opens the block.
    line: usize,
    script: String,
}

fn examples() -> Vec<Example> {
    let mut examples = Vec::new();
    let mut open: Option<Example> = None;
    for (at, text) in GUIDE.lines().enumerate() {
        match (&mut open, text) {
            (None, "```lua") => {
                open = Some(Example {
                    line: at + 1,
                    script: String::new(),
                });
            }
            (Some(_), "```") => examples.extend(open.take()),
            (Some(example), _) => {
                example.script.push_str(text);
                example.script.push('\n');
            }
            (None, _) => assert!(!text.trim_start().starts_with("```lua"), "line {}", at + 1),
        }
    }
    assert!(open.is_none());
    examples
}

async fn host() -> Host {
    let store = NativeBackend::new();
    for edges in ["document_relations", "authorship"] {
        store
            .ensure_collection(edges, CollectionType::Edge)
            .await
            .unwrap();
    }
    let document = |collection: &str, doc: Value| BatchOp::Insert {
        collection: collection.into(),
        doc,
    };
    let ops = vec![
        document(
            "documents",
            json!({ "_key": "100", "title": "Graph theory", "content": "Pairwise relations.",
                    "category": "mathematics", "score": 4, "year": 2019, "embedding": [1.0, 0.0, 0.0] }),
        ),
        document(
            "documents",
            json!({ "_key": "200", "title": "Introduction to trees", "content": "Branches.",
                    "category": "mathematics", "score": 6, "year": 2021, "embedding": [0.8, 0.6, 0.0] }),
        ),
        document(
            "documents",
            json!({ "_key": "300", "title": "Rust programming", "content": "Ownership.",
                    "category": "programming", "score": 8, "year": 2024, "embedding": [0.0, 0.0, 1.0] }),
        ),
        document(
            "embeddings",
            json!({ "_key": "e1", "document_id": "documents/200", "embedding": [0.0, 1.0, 0.0] }),
        ),
        document(
            "embeddings",
            json!({ "_key": "e2", "document_id": "documents/100", "embedding": [1.0, 0.0, 0.0] }),
        ),
        document("people", json!({ "_key": "ada", "title": "Ada" })),
        document(
            "pages",
            json!({ "_key": "home", "slug": "home", "hits": 7 }),
        ),
        document("accounts", json!({ "_key": "ada", "balance": 100 })),
        document("accounts", json!({ "_key": "bob", "balance": 50 })),
        document("transfers", json!({ "_key": "first" })),
        document("items", json!({ "_key": "lamp", "stock": 2 })),
    ];
    store.execute_batch(ops).await.unwrap();
    for (collection, from, to, kind) in [
        (
            "document_relations",
            "documents/100",
            "documents/200",
            "cites",
        ),
        (
            "document_relations",
            "documents/200",
            "documents/300",
            "related_to",
        ),
        ("authorship", "documents/100", "people/ada", "written_by"),
    ] {
        store
            .upsert_edge(collection, from, to, kind, json!({ "confidence": 1.0 }))
            .await
            .unwrap();
    }
    let mut host = Host::on(Arc::new(store));
    host.embedder = Some(Arc::new(|_| Box::pin(async { Ok(vec![1.0, 0.0, 0.0]) })));
    host
}

/// Equal, with numbers compared as numbers: the guide writes 1.0 where the
/// answer is 1.0000000001.
fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => {
            (left.as_f64().unwrap() - right.as_f64().unwrap()).abs() < 1e-6
        }
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(l, r)| same(l, r))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .all(|(name, l)| right.get(name).is_some_and(|r| same(l, r)))
        }
        _ => left == right,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_script_of_the_guide_answers_what_it_says() {
    let examples = examples();
    assert!(examples.len() > 30, "{} scripts", examples.len());
    let mut wrong = Vec::new();
    for Example { line, script } in examples {
        let lines: Vec<&str> = script.lines().collect();
        let params = lines[0].strip_prefix("-- params: ");
        let params = params.map_or(Value::Null, |json| {
            serde_json::from_str(json).unwrap_or_else(|error| panic!("line {line}: {error}"))
        });
        let last = lines.last().unwrap();
        let Some(expected) = last.strip_prefix("-- => ") else {
            wrong.push(format!("line {line}: it does not say what it answers"));
            continue;
        };
        let result = host().await.run_with(&script, params).await;
        let problem = match (expected.strip_prefix("error: "), result) {
            (Some(text), Err(error)) if error.message.contains(text) => None,
            (None, Ok(answer)) => {
                let expected: Value = serde_json::from_str(expected)
                    .unwrap_or_else(|error| panic!("line {line}: {error}"));
                (!same(&answer, &expected)).then(|| answer.to_string())
            }
            (_, Ok(answer)) => Some(format!("no error, but {answer}")),
            (_, Err(error)) => Some(format!("{error}\n{:?}", error.traceback)),
        };
        wrong.extend(problem.map(|problem| format!("line {line}: {problem}")));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The table of functions, and the list of globals that do not exist.
#[tokio::test(flavor = "multi_thread")]
async fn the_lists_of_the_guide_are_complete() {
    let script = r#"
        local names = {}
        for name in pairs(graph) do names[#names + 1] = "graph." .. name end
        for name in pairs(utf8) do names[#names + 1] = "utf8." .. name end
        return names"#;
    let names = Host::empty().answer(script).await;
    let reference = GUIDE.split("## All functions\n").nth(1).unwrap();
    for name in names.as_array().unwrap() {
        let name = name.as_str().unwrap();
        let listed =
            reference.contains(&format!("`{name}(")) || reference.contains(&format!("`{name}`"));
        assert!(listed, "{name} is not in the guide");
    }

    let standard = "_G _VERSION assert collectgarbage coroutine debug dofile error gcinfo getfenv \
                    getmetatable io ipairs jit ffi load loadfile loadstring math module newproxy \
                    next os package pairs pcall print rawequal rawget rawset require select \
                    setfenv setmetatable string table tonumber tostring type unpack xpcall bit";
    let section = GUIDE.split("## What a script cannot do\n").nth(1).unwrap();
    let list = section.split("do not exist:").nth(1).unwrap();
    let list = list.split("```").next().unwrap();
    let said: BTreeSet<&str> = list.split('`').skip(1).step_by(2).collect();
    let mut missing = BTreeSet::new();
    for name in standard.split_whitespace() {
        let there = Host::empty().answer(&format!("return {name} ~= nil")).await;
        if there == json!(false) {
            missing.insert(name);
        }
    }
    assert_eq!(said, missing);
}
