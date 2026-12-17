//! Numeric search parameters that cannot give a meaningful answer are
//! refused with a validation error (400) before any embedding or scan.

use axum::Json;
use axum::extract::State;
use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::*;
use crate::state::AppState;

fn refused(result: Result<Json<Value>, AppError>, what: &str, needles: &[&str]) {
    match result {
        Err(AppError(CogniGraphError::ValidationError(message))) => {
            for needle in needles {
                assert!(message.contains(needle), "{what}: {message}");
            }
        }
        Err(other) => panic!("{what}: expected a validation error, got {other:?}"),
        Ok(Json(body)) => panic!("{what}: accepted with {body}"),
    }
}

fn body<T: serde::de::DeserializeOwned>(value: Value) -> Json<T> {
    Json(serde_json::from_value(value).unwrap())
}

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// Two documents found by both legs, with vectors of length 2.
async fn backend() -> NativeBackend {
    let backend = NativeBackend::new();
    for (key, content, embedding) in [
        ("a", "alpha", json!([1.0, 0.0])),
        ("b", "alpha beta", json!([0.0, 1.0])),
    ] {
        backend
            .create_document("documents", json!({"_key": key, "content": content}))
            .await
            .unwrap();
        backend
            .create_document(
                "embeddings",
                json!({"_key": key, "document_id": format!("documents/{key}"), "embedding": embedding}),
            )
            .await
            .unwrap();
    }
    backend
}

#[tokio::test]
async fn the_vector_route_refuses_a_query_no_stored_vector_can_match() {
    let state = AppState::new(backend().await);
    refused(
        basic::vector_search(State(state.clone()), body(json!({"vector": []}))).await,
        "an empty vector",
        &["empty"],
    );
    for vector in [json!([1.0]), json!([1.0, 0.0, 0.0])] {
        let length = vector.as_array().unwrap().len();
        refused(
            basic::vector_search(State(state.clone()), body(json!({"vector": vector}))).await,
            "a vector of another length",
            &[
                &format!("dimension is {length}"),
                "dimension 2",
                "`embeddings`",
            ],
        );
    }
    let Json(found) =
        basic::vector_search(State(state.clone()), body(json!({"vector": [1.0, 0.0]})))
            .await
            .unwrap();
    assert_eq!(found["count"], json!(1));
}

/// Cosine similarity lies in [-1, 1]: a threshold outside it either accepts
/// everything or nothing. Every route that takes one refuses it first, so
/// these answer 400 on a server with no embedding provider.
#[tokio::test]
async fn thresholds_outside_the_cosine_range_are_refused_on_every_route() {
    let state = AppState::new(backend().await);
    for threshold in [1.000_001, -1.000_001, 2.0, -5.0, 1e300] {
        let what = format!("threshold {threshold}");
        refused(
            basic::vector_search(
                State(state.clone()),
                body(json!({"vector": [1.0, 0.0], "threshold": threshold})),
            )
            .await,
            &what,
            &["`threshold`", "between -1 and 1"],
        );
        for route in ["semantic", "hybrid", "graph-augmented"] {
            let request = json!({"query": "alpha", "threshold": threshold});
            let result = match route {
                "semantic" => semantic::semantic_search(State(state.clone()), body(request)).await,
                "hybrid" => hybrid::hybrid_search(State(state.clone()), body(request)).await,
                _ => {
                    graph_augmented::graph_augmented_search(State(state.clone()), body(request))
                        .await
                }
            };
            refused(result, &format!("{route}, {what}"), &["`threshold`"]);
        }
    }
    // The ends of the range are accepted.
    for (threshold, count) in [(1.0, 1), (-1.0, 2)] {
        let Json(found) = basic::vector_search(
            State(state.clone()),
            body(json!({"vector": [1.0, 0.0], "threshold": threshold})),
        )
        .await
        .unwrap();
        assert_eq!(found["count"], json!(count), "threshold {threshold}");
    }
}

/// `rrf_k` divides every rank term: zero or a negative value makes a term
/// infinite (serialised as `null`) or negative. A negative weight ranks a
/// leg's best matches last. Both are refused before embedding, and even
/// with `limit: 0`.
#[tokio::test]
async fn hybrid_refuses_a_rank_constant_or_weight_that_inverts_the_fusion() {
    let state = AppState::new(backend().await);
    for (field, value, needle) in [
        ("rrf_k", json!(-1.0), "greater than 0"),
        ("rrf_k", json!(0.0), "greater than 0"),
        ("rrf_k", json!(-60.0), "greater than 0"),
        ("bm25_weight", json!(-0.5), "at least 0"),
        ("vector_weight", json!(-1e-9), "at least 0"),
        ("side_view_weight", json!(-2.0), "at least 0"),
    ] {
        for limit in [10, 0] {
            let mut request = json!({"query": "alpha", "limit": limit});
            request[field] = value.clone();
            refused(
                hybrid::hybrid_search(State(state.clone()), body(request)).await,
                &format!("{field} {value}, limit {limit}"),
                &[&format!("`{field}`"), needle],
            );
        }
    }
}

/// At the edges of what is accepted (a tiny `rrf_k`, zero and large
/// weights, the lowest threshold) every fused score is a finite number. When
/// both legs weigh nothing, no leg adds a row and the answer is empty.
#[tokio::test]
async fn accepted_hybrid_parameters_give_finite_scores() {
    let state = AppState::new(backend().await).with_embedder(FixedEmbedder);
    for (rrf_k, bm25_weight, vector_weight, expected) in [
        (1e-9, 0.0, 1.0, 2),
        (1e-9, 1.0, 0.0, 2),
        (60.0, 0.0, 0.0, 0),
        (0.5, 1e6, 1e6, 2),
    ] {
        let Json(found) = hybrid::hybrid_search(
            State(state.clone()),
            body(json!({"query": "alpha", "threshold": -1.0, "rrf_k": rrf_k,
                        "bm25_weight": bm25_weight, "vector_weight": vector_weight})),
        )
        .await
        .unwrap();
        let rows = found["results"].as_array().unwrap();
        assert_eq!(rows.len(), expected, "{found}");
        for row in rows {
            assert!(row["score"].as_f64().is_some_and(f64::is_finite), "{row}");
        }
        assert!(!found.to_string().contains("\"score\":null"), "{found}");
    }
}
