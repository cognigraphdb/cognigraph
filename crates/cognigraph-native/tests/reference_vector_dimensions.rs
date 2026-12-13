//! `VECTOR_SEARCH` refuses the same query vectors in the in-memory reference
//! engine as in Native: an empty one always, and one whose length matches no
//! stored vector of the collection (vectors out of range or empty are not
//! counted). A collection holding no vector accepts any length and finds
//! nothing. Both engines answer the same cases over the same rows, in every
//! Native storage mode, with the same error.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    ExecutionError, InMemoryDataset, parse_and_execute, parse_and_execute_backend,
};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-reference-vector-dimensions-{}",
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

fn doc(collection: &str, key: &str, embedding: Option<Value>) -> Value {
    let mut row = json!({ "_key": key, "_id": format!("{collection}/{key}") });
    if let Some(embedding) = embedding {
        row["embedding"] = embedding;
    }
    row
}

/// `empty` holds nothing; `plain` only 2-dimensional vectors; `mixed` 2 and
/// 3 dimensions plus rows that never count: no embedding, an empty one and
/// a 4-dimensional one out of range; `unscored` only rows that never count.
fn collections() -> Vec<(&'static str, Vec<Value>)> {
    vec![
        ("empty", Vec::new()),
        (
            "plain",
            vec![
                doc("plain", "p1", Some(json!([1.0, 2.0]))),
                doc("plain", "p2", Some(json!([2.0, 1.0]))),
            ],
        ),
        (
            "mixed",
            vec![
                doc("mixed", "m2", Some(json!([1.0, 2.0]))),
                doc("mixed", "m3", Some(json!([1.0, 0.0, 0.0]))),
                doc("mixed", "none", None),
                doc("mixed", "blank", Some(json!([]))),
                doc("mixed", "huge", Some(json!([1e300, 1e300, 1e300, 1e300]))),
            ],
        ),
        (
            "unscored",
            vec![
                doc("unscored", "none", None),
                doc("unscored", "huge", Some(json!([1e300, 1e300, 1e300]))),
            ],
        ),
    ]
}

const QUERIES: [&str; 6] = [
    "[]",
    "[1, 2]",
    "[1, 2, 3]",
    "[1, 0, 0]",
    "[1, 2, 3, 4]",
    "[0, 0]",
];

async fn native(mode: &str, dir: &TempDir) -> NativeBackend {
    let backend = match mode {
        "memory" => NativeBackend::new(),
        "resident-sidecar" => NativeBackend::open_with_modes(
            dir.0.join("store.redb"),
            VectorMode::Sidecar,
            StorageMode::Resident,
            4096,
        )
        .unwrap(),
        _ => NativeBackend::open_with_modes(
            dir.0.join("store.redb"),
            VectorMode::Sidecar,
            StorageMode::Paged,
            4096,
        )
        .unwrap(),
    };
    for (name, rows) in collections() {
        backend
            .ensure_collection(name, CollectionType::Document)
            .await
            .unwrap();
        for row in rows {
            backend.create_document(name, row).await.unwrap();
        }
    }
    backend
}

fn reference() -> InMemoryDataset {
    collections()
        .into_iter()
        .fold(InMemoryDataset::new(), |dataset, (name, rows)| {
            dataset.with_collection(name, rows)
        })
}

fn query(collection: &str, vector: &str) -> String {
    format!("FOR v IN VECTOR_SEARCH({collection}, {vector}) SORT v._key RETURN v._key")
}

/// What `query` gives in the reference engine.
fn expected(collection: &str, vector: &str) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute(&query(collection, vector), &reference(), &HashMap::new())
}

#[tokio::test]
async fn both_engines_refuse_and_accept_the_same_queries() {
    for mode in ["memory", "resident-sidecar", "paged-sidecar"] {
        let dir = TempDir::new();
        let backend = native(mode, &dir).await;
        for (collection, _) in collections().into_iter().chain([("missing", Vec::new())]) {
            for vector in QUERIES {
                let text = query(collection, vector);
                let native = parse_and_execute_backend(&text, &backend, &HashMap::new()).await;
                assert_eq!(expected(collection, vector), native, "{mode}: {text}");
            }
        }
    }
}

fn invalid(result: Result<Vec<Value>, ExecutionError>) -> String {
    match result {
        Err(ExecutionError::InvalidInput(message)) => message,
        other => panic!("expected invalid input, got {other:?}"),
    }
}

#[test]
fn an_empty_query_vector_is_refused_everywhere() {
    for collection in ["empty", "plain", "mixed", "unscored"] {
        assert_eq!(
            invalid(expected(collection, "[]")),
            "the query vector is empty",
            "{collection}"
        );
    }
    assert_eq!(
        invalid(expected("missing", "[]")),
        "the query vector is empty"
    );
}

#[test]
fn a_length_no_stored_vector_has_is_refused() {
    assert_eq!(
        invalid(expected("plain", "[1, 2, 3]")),
        "the query vector's dimension is 3; the vectors in `plain` have dimension 2"
    );
    assert_eq!(
        invalid(expected("mixed", "[1, 2, 3, 4]")),
        "the query vector's dimension is 4; the vectors in `mixed` have dimension 2 or 3"
    );
}

#[test]
fn matching_lengths_and_vectorless_collections_answer() {
    assert_eq!(
        expected("plain", "[1, 2]").unwrap(),
        vec![json!("p1"), json!("p2")]
    );
    assert_eq!(expected("mixed", "[1, 2]").unwrap(), vec![json!("m2")]);
    assert_eq!(expected("mixed", "[1, 0, 0]").unwrap(), vec![json!("m3")]);
    assert_eq!(expected("plain", "[0, 0]").unwrap(), Vec::<Value>::new());
    for vector in ["[1, 2]", "[1, 2, 3]", "[1, 2, 3, 4]"] {
        assert_eq!(expected("empty", vector).unwrap(), Vec::<Value>::new());
        assert_eq!(expected("unscored", vector).unwrap(), Vec::<Value>::new());
    }
    assert_eq!(
        expected("missing", "[1, 2]"),
        Err(ExecutionError::CollectionNotFound("missing".into()))
    );
}
