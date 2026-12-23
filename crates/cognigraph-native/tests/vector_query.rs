//! Native vector search query lengths beyond the shared contract (which
//! `run_all` checks in every storage mode): a resident collection may hold
//! vectors of several lengths, and an empty stored vector matches nothing.

use cognigraph_core::{CogniGraphError, GraphBackend, VectorSearchOpts};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

fn opts() -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit: 10,
        model_name: None,
        filter: Vec::new(),
    }
}

async fn keys(backend: &NativeBackend, query: &[f64]) -> Vec<Value> {
    backend
        .vector_search("vecs", query, &opts())
        .await
        .unwrap()
        .into_iter()
        .map(|hit| hit.document["_key"].clone())
        .collect()
}

#[tokio::test]
async fn a_collection_of_two_lengths_accepts_either_and_names_both() {
    let backend = NativeBackend::new();
    for (key, embedding) in [
        ("a", json!([1.0, 0.0])),
        ("b", json!([0.0, 1.0, 0.0])),
        ("empty", json!([])),
    ] {
        backend
            .create_document("vecs", json!({"_key": key, "embedding": embedding}))
            .await
            .unwrap();
    }
    assert_eq!(keys(&backend, &[1.0, 0.0]).await, [json!("a")]);
    assert_eq!(keys(&backend, &[0.0, 1.0, 0.0]).await, [json!("b")]);
    for query in [&[1.0][..], &[1.0, 0.0, 0.0, 0.0][..]] {
        match backend.vector_search("vecs", query, &opts()).await {
            Err(CogniGraphError::ValidationError(message)) => {
                assert!(
                    message.contains(&format!("dimension is {}", query.len())),
                    "{message}"
                );
                // The empty stored vector is not a length a query can match.
                assert!(message.contains("dimension 2 or 3"), "{message}");
            }
            other => panic!("expected a validation error, got {other:?}"),
        }
    }
}

/// The empty-query refusal comes before the collection is read, so it holds
/// for a collection that does not exist.
#[tokio::test]
async fn an_empty_query_is_refused_before_the_collection_is_read() {
    let backend = NativeBackend::new();
    match backend.vector_search("absent", &[], &opts()).await {
        Err(CogniGraphError::ValidationError(message)) => {
            assert!(message.contains("empty"), "{message}")
        }
        other => panic!("expected a validation error, got {other:?}"),
    }
    assert!(matches!(
        backend.vector_search("absent", &[1.0], &opts()).await,
        Err(CogniGraphError::CollectionNotFound(_))
    ));
}
