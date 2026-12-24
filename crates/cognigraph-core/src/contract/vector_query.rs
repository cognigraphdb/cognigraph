//! A vector search query must have a shape some stored vector can match.

use serde_json::json;

use crate::{CogniGraphError, CollectionType, GraphBackend, VectorSearchOpts};

fn opts() -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit: 10,
        model_name: None,
        filter: Vec::new(),
    }
}

fn refused(result: crate::Result<Vec<crate::SearchHit>>, what: &str, needles: &[&str]) {
    match result {
        Err(CogniGraphError::ValidationError(message)) => {
            for needle in needles {
                assert!(message.contains(needle), "{what}: {message}");
            }
        }
        other => panic!("{what}: expected a validation error, got {other:?}"),
    }
}

/// An empty query vector is refused, as is one whose length matches no
/// vector stored in the collection; the message names the stored length. A
/// collection that holds no vector accepts any non-empty query and finds
/// nothing, and a zero query of the stored length still finds nothing.
pub async fn vector_query_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_vector_query");
    let late = format!("{prefix}_vector_query_late");
    let bare = format!("{prefix}_vector_query_bare");
    for name in [&col, &late, &bare] {
        backend.drop_collection(name).await.ok();
        backend
            .ensure_collection(name, CollectionType::Document)
            .await
            .unwrap();
    }

    // A collection with no vector: any length is accepted, nothing is found.
    for query in [&[1.0][..], &[1.0, 0.0, 0.0][..]] {
        assert!(
            backend
                .vector_search(&bare, query, &opts())
                .await
                .unwrap()
                .is_empty(),
            "a collection with no vector"
        );
    }
    backend
        .create_document(&bare, json!({"_key": "text", "title": "no vector"}))
        .await
        .unwrap();
    assert!(
        backend
            .vector_search(&bare, &[1.0, 0.0, 0.0], &opts())
            .await
            .unwrap()
            .is_empty(),
        "documents without a vector"
    );
    refused(
        backend.vector_search(&bare, &[], &opts()).await,
        "an empty query on a collection with no vector",
        &["empty"],
    );

    // `late` is searched while empty, so a sidecar sees its vectors as
    // writes after the build; `col` is first searched once they are stored,
    // so a sidecar holds them in its base file.
    assert!(
        backend
            .vector_search(&late, &[1.0, 0.0, 0.0], &opts())
            .await
            .unwrap()
            .is_empty()
    );
    for name in [&col, &late] {
        for (key, embedding) in [("a", json!([1.0, 0.0])), ("b", json!([0.0, 1.0]))] {
            backend
                .create_document(name, json!({ "_key": key, "embedding": embedding }))
                .await
                .unwrap();
        }
    }
    for col in [&col, &late] {
        stored_length_contract(backend, col).await;
    }

    for name in [&col, &late, &bare] {
        backend.drop_collection(name).await.unwrap();
    }
}

/// `col` holds the vectors `a` = [1, 0] and `b` = [0, 1].
async fn stored_length_contract(backend: &dyn GraphBackend, col: &str) {
    refused(
        backend.vector_search(col, &[], &opts()).await,
        "an empty query",
        &["empty"],
    );
    for query in [&[1.0][..], &[1.0, 0.0, 0.0][..]] {
        refused(
            backend.vector_search(col, query, &opts()).await,
            "a query of another length",
            &[&format!("dimension is {}", query.len()), "dimension 2", col],
        );
    }
    // The stored length is accepted, also with a model nothing carries.
    let hits = backend
        .vector_search(col, &[1.0, 0.0], &opts())
        .await
        .unwrap();
    assert_eq!(hits[0].document["_key"], json!("a"));
    let other_model = VectorSearchOpts {
        model_name: Some("absent".into()),
        ..opts()
    };
    assert!(
        backend
            .vector_search(col, &[1.0, 0.0], &other_model)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        backend
            .vector_search(col, &[0.0, 0.0], &opts())
            .await
            .unwrap()
            .is_empty(),
        "a zero query of the stored length"
    );
}
