//! Vector search scores only embeddings inside the range every storage
//! mode can represent: a stored row outside it is kept and readable but
//! never a hit, and a query vector outside it is refused.

use serde_json::{Value, json};

use crate::{CogniGraphError, CollectionType, GraphBackend, VectorSearchOpts};

fn opts(limit: usize) -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit,
        model_name: None,
        filter: Vec::new(),
    }
}

async fn hit_keys(
    backend: &dyn GraphBackend,
    col: &str,
    query: &[f64],
    limit: usize,
) -> Vec<String> {
    backend
        .vector_search(col, query, &opts(limit))
        .await
        .unwrap()
        .into_iter()
        .map(|hit| {
            hit.document["_key"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

/// Three in-range rows and three outside the range: one whose largest
/// component overflows a 32-bit float, one whose squared norm overflows a
/// 64-bit float, and one whose components underflow a 32-bit float. Each
/// out-of-range row points closer to the query than the third in-range row,
/// so a search that scored it would return it. The search returns the
/// in-range rows in score order, the stored rows stay readable, a row
/// updated out of the range leaves the hits and comes back when updated
/// into it, and a query vector outside the range is refused.
pub async fn vector_range_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_vector_range");
    backend.drop_collection(&col).await.ok();
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();
    let rows: [(&str, Value); 6] = [
        ("a", json!([1.0, 0.0])),
        ("b", json!([0.6, 0.8])),
        ("c", json!([0.0, 1.0])),
        ("over_f32", json!([1e41, 1e41])),
        ("over_f64", json!([1e300, 1e300])),
        ("under_f32", json!([1e-40, 1e-41])),
    ];
    for (key, embedding) in &rows {
        backend
            .create_document(&col, json!({ "_key": key, "embedding": embedding }))
            .await
            .unwrap();
    }

    let expected = ["a", "b", "c"];
    assert_eq!(hit_keys(backend, &col, &[1.0, 0.0], 10).await, expected);
    assert_eq!(hit_keys(backend, &col, &[1.0, 0.0], 3).await, expected);
    for (key, embedding) in &rows[3..] {
        // Sidecar mode leaves embeddings out of reads; a mode that returns
        // one returns it unchanged.
        let stored = backend.get_document(&col, key).await.unwrap().unwrap();
        assert!(
            stored
                .get("embedding")
                .is_none_or(|stored| stored == embedding),
            "{key} stays stored: {stored}"
        );
    }

    // An update out of the range removes the row from the hits; an update
    // back into it restores the row.
    backend
        .update_document(&col, "b", json!({ "embedding": [1e41, 1e41] }))
        .await
        .unwrap();
    assert_eq!(hit_keys(backend, &col, &[1.0, 0.0], 10).await, ["a", "c"]);
    backend
        .update_document(&col, "b", json!({ "embedding": [0.6, 0.8] }))
        .await
        .unwrap();
    assert_eq!(hit_keys(backend, &col, &[1.0, 0.0], 10).await, expected);

    for (query, what) in [
        (
            vec![1e41, 0.0],
            "a query whose largest component overflows a 32-bit float",
        ),
        (
            vec![1e300, 1e300],
            "a query whose squared norm overflows a 64-bit float",
        ),
        (
            vec![1e-40, 0.0],
            "a query whose components underflow a 32-bit float",
        ),
        (vec![f64::NAN, 1.0], "a query with a NaN component"),
        (
            vec![f64::INFINITY, 0.0],
            "a query with an infinite component",
        ),
    ] {
        match backend.vector_search(&col, &query, &opts(10)).await {
            Err(CogniGraphError::ValidationError(message)) => {
                assert!(message.contains("out of range"), "{what}: {message}");
            }
            other => panic!("{what}: expected a validation error, got {other:?}"),
        }
    }
    // A zero query is in range and still finds nothing.
    assert!(hit_keys(backend, &col, &[0.0, 0.0], 10).await.is_empty());

    backend.drop_collection(&col).await.unwrap();
}
