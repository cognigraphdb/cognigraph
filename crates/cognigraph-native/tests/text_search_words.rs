//! A word finds the documents that hold it in whatever case it is written, in
//! every storage mode, before and after a restart, and in the same way in the
//! in-memory engine.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_and_execute_backend};
use serde_json::{Value, json};

/// Each line is one word; any form of it finds all of them and nothing else.
const WORDS: [&[&str]; 6] = [
    &["ΣΟΦΟΣ", "σοφος", "Σοφος", "σοφοσ"],
    &[
        "İstanbul",
        "İSTANBUL",
        "ISTANBUL",
        "istanbul",
        "i\u{307}stanbul",
    ],
    &["KIRMIZI", "kırmızı"],
    &["straße", "STRAẞE"],
    &["STRASSE", "Strasse"],
    &["école", "ÉCOLE"],
];

fn docs() -> Vec<Value> {
    let forms = WORDS.iter().enumerate().flat_map(|(word, forms)| {
        (forms.iter().enumerate())
            .map(move |(form, text)| (format!("{word}{form}"), format!("x, {text}!")))
    });
    forms
        .map(|(key, text)| json!({"_key": key, "_id": format!("docs/{key}"), "t": text}))
        .collect()
}

async fn check(backend: &NativeBackend, label: &str) {
    let memory = InMemoryDataset::new().with_collection("docs", docs());
    let query = "FOR d IN TEXT_SEARCH(docs, @q, [\"t\"]) SORT d._key RETURN d._key";
    for (word, forms) in WORDS.iter().enumerate() {
        let wanted: Vec<String> = (0..forms.len())
            .map(|form| format!("{word}{form}"))
            .collect();
        for form in *forms {
            let result = backend
                .text_search_with_coverage("docs", form, &["t".into()], 100)
                .await
                .unwrap();
            let mut found: Vec<&str> = result
                .hits
                .iter()
                .map(|hit| hit.document["_key"].as_str().unwrap())
                .collect();
            found.sort_unstable();
            assert_eq!(found, wanted, "{label}: {form:?}");
            assert_eq!(result.term_coverage, Some(1.0), "{label}: {form:?}");
            let binds = HashMap::from([("q".to_string(), json!(form))]);
            let rows = parse_and_execute_backend(query, backend, &binds)
                .await
                .unwrap();
            assert_eq!(rows, wanted, "{label}, CGQL: {form:?}");
            let rows = parse_and_execute(query, &memory, &binds).unwrap();
            assert_eq!(rows, wanted, "in memory: {form:?}");
        }
    }
}

async fn seed(backend: &NativeBackend) {
    backend
        .ensure_collection("docs", CollectionType::Document)
        .await
        .unwrap();
    let mut rows = docs();
    for row in &mut rows {
        row.as_object_mut().unwrap().remove("_id");
    }
    backend.bulk_insert("docs", rows).unwrap();
}

#[tokio::test]
async fn a_word_finds_itself_in_any_case() {
    let dir = std::env::temp_dir().join(format!("cognigraph-words-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let backend = NativeBackend::new();
    seed(&backend).await;
    check(&backend, "memory").await;
    for (name, vector, storage) in [
        ("embedded", VectorMode::Embedded, StorageMode::Resident),
        ("sidecar", VectorMode::Sidecar, StorageMode::Resident),
        ("paged", VectorMode::Sidecar, StorageMode::Paged),
    ] {
        let open = || {
            NativeBackend::open_with_modes(
                dir.join(format!("{name}.redb")),
                vector,
                storage,
                1 << 20,
            )
            .unwrap()
        };
        let backend = open();
        seed(&backend).await;
        check(&backend, name).await;
        drop(backend);
        check(&open(), &format!("{name}, reopened")).await;
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
