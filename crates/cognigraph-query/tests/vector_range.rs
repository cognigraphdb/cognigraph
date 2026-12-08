//! `VECTOR_SEARCH` over an in-memory dataset scores only embeddings inside
//! the range every Native storage mode can represent, and refuses a query
//! vector outside it, as a backend search does.

use std::collections::HashMap;

use cognigraph_query::{ExecutionError, InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

const QUERY: &str = "FOR d IN VECTOR_SEARCH(documents, @embedding) RETURN d._key";

fn dataset() -> InMemoryDataset {
    let rows = [
        ("a", json!([1.0, 0.0])),
        ("b", json!([0.6, 0.8])),
        ("c", json!([0.0, 1.0])),
        ("over_f32", json!([1e41, 1e41])),
        ("over_f64", json!([1e300, 1e300])),
        ("under_f32", json!([1e-40, 1e-41])),
    ];
    InMemoryDataset::new().with_collection(
        "documents",
        rows.into_iter()
            .map(|(key, embedding)| json!({ "_key": key, "embedding": embedding }))
            .collect(),
    )
}

fn run(embedding: Value) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute(
        QUERY,
        &dataset(),
        &HashMap::from([("embedding".to_string(), embedding)]),
    )
}

#[test]
fn out_of_range_rows_are_never_hits() {
    assert_eq!(
        run(json!([1.0, 0.0])).unwrap(),
        [json!("a"), json!("b"), json!("c")]
    );
}

#[test]
fn an_out_of_range_query_is_invalid_input() {
    for (embedding, what) in [
        (json!([1e41, 0.0]), "a component over the 32-bit maximum"),
        (
            json!([1e300, 1e300]),
            "a squared norm over the 64-bit maximum",
        ),
        (json!([1e-40, 0.0]), "components that underflow"),
    ] {
        match run(embedding) {
            Err(ExecutionError::InvalidInput(message)) => {
                assert!(message.contains("out of range"), "{what}: {message}");
            }
            other => panic!("{what}: expected invalid input, got {other:?}"),
        }
    }
}
