//! How a leg's several hits for one parent document count in the fused
//! score. `sum` (the default) adds every hit at its own rank, so a parent
//! with many matching chunks collects many contributions; `best` counts only
//! a parent's best hit, at that hit's rank in the leg; `collapsed` ranks each
//! leg by its distinct parents.

use super::*;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// Only `documents/a` matches the text "alpha" (BM25 rank 0). The vector leg
/// returns, by similarity to the query vector: b1, b2, a1, b3. So `b` has
/// three chunk hits (positions 0, 1, 3) and `a` one (position 2). Two side
/// views point at `b` and one at `a`, in the order b, b, a.
async fn state() -> AppState {
    let backend = NativeBackend::new();
    backend
        .create_document("documents", json!({"_key": "a", "content": "alpha"}))
        .await
        .unwrap();
    backend
        .create_document("documents", json!({"_key": "b", "content": "beta"}))
        .await
        .unwrap();
    for (key, parent, vector) in [
        ("b1", "b", [1.0, 0.0]),
        ("b2", "b", [0.9, 0.1]),
        ("a1", "a", [0.8, 0.3]),
        ("b3", "b", [0.5, 0.5]),
    ] {
        backend
            .create_document(
                "embeddings",
                json!({"_key": key, "document_id": format!("documents/{parent}"), "embedding": vector}),
            )
            .await
            .unwrap();
    }
    for (key, parent, vector) in [
        ("s1", "b", [1.0, 0.0]),
        ("s2", "b", [0.9, 0.1]),
        ("s3", "a", [0.8, 0.3]),
    ] {
        backend
            .create_document(
                "sv",
                json!({"_key": key, "document_id": format!("documents/{parent}"), "embedding": vector}),
            )
            .await
            .unwrap();
    }
    AppState::new(backend).with_embedder(FixedEmbedder)
}

async fn scores(state: &AppState, extra: Value) -> Vec<(String, f64)> {
    let mut body = json!({"query": "alpha", "threshold": 0.0, "limit": 10});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let request: HybridSearchRequest = serde_json::from_value(body).unwrap();
    let answer = hybrid_search(State(state.clone()), Json(request))
        .await
        .unwrap_or_else(|_| panic!("hybrid search failed"))
        .0;
    answer["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["document_id"].as_str().unwrap().to_owned(),
                row["score"].as_f64().unwrap(),
            )
        })
        .collect()
}

fn rrf(rank: usize) -> f64 {
    0.5 / (60.0 + rank as f64 + 1.0)
}

fn assert_scores(actual: &[(String, f64)], expected: &[(&str, f64)]) {
    let ids: Vec<&str> = actual.iter().map(|(id, _)| id.as_str()).collect();
    let want: Vec<&str> = expected.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, want);
    for ((id, score), (_, expected)) in actual.iter().zip(expected) {
        assert!(
            (score - expected).abs() < 1e-12,
            "{id}: {score} != {expected}"
        );
    }
}

#[tokio::test]
async fn sum_adds_every_chunk_hit() {
    let state = state().await;
    assert_scores(
        &scores(&state, json!({"parent_hits": "sum"})).await,
        &[
            ("documents/b", rrf(0) + rrf(1) + rrf(3)),
            ("documents/a", rrf(0) + rrf(2)),
        ],
    );
}

#[tokio::test]
async fn best_is_the_default() {
    let state = state().await;
    let best = [("documents/a", rrf(0) + rrf(2)), ("documents/b", rrf(0))];
    assert_scores(&scores(&state, json!({})).await, &best);
    assert_scores(&scores(&state, json!({"parent_hits": "best"})).await, &best);
}

#[tokio::test]
async fn best_counts_only_each_parents_best_hit_at_its_rank() {
    let state = state().await;
    assert_scores(
        &scores(&state, json!({"parent_hits": "best"})).await,
        &[("documents/a", rrf(0) + rrf(2)), ("documents/b", rrf(0))],
    );
}

#[tokio::test]
async fn collapsed_ranks_each_leg_by_its_distinct_parents() {
    let state = state().await;
    assert_scores(
        &scores(&state, json!({"parent_hits": "collapsed"})).await,
        &[("documents/a", rrf(0) + rrf(1)), ("documents/b", rrf(0))],
    );
}

#[tokio::test]
async fn the_side_view_leg_follows_the_same_rule() {
    let state = state().await;
    let side_views = json!({"include_side_views": true, "side_views_collection": "sv"});
    let with = |mode: &str| {
        let mut body = side_views.clone();
        body["parent_hits"] = json!(mode);
        body
    };
    assert_scores(
        &scores(&state, with("sum")).await,
        &[
            ("documents/b", rrf(0) + rrf(1) + rrf(3) + rrf(0) + rrf(1)),
            ("documents/a", rrf(0) + rrf(2) + rrf(2)),
        ],
    );
    assert_scores(
        &scores(&state, with("best")).await,
        &[
            ("documents/a", rrf(0) + rrf(2) + rrf(2)),
            ("documents/b", rrf(0) + rrf(0)),
        ],
    );
    assert_scores(
        &scores(&state, with("collapsed")).await,
        &[
            ("documents/a", rrf(0) + rrf(1) + rrf(1)),
            ("documents/b", rrf(0) + rrf(0)),
        ],
    );
}

#[test]
fn an_unknown_value_is_refused() {
    let refused = serde_json::from_value::<HybridSearchRequest>(
        json!({"query": "alpha", "parent_hits": "max"}),
    );
    assert!(refused.is_err());
}

#[test]
fn every_cache_key_names_the_mode_so_entries_cached_under_the_old_default_never_match() {
    let request = |extra: Value| {
        let mut body = json!({"query": "alpha"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value::<HybridSearchRequest>(body)
            .unwrap()
            .cache_key()
            .unwrap()
            .params
    };
    // Keys written before the default changed held no `parent_hits` and
    // were computed with `sum`; a key without the field must never be made.
    let default = request(json!({}));
    assert!(default.contains(r#""parent_hits":"best""#), "{default}");
    assert_eq!(default, request(json!({"parent_hits": "best"})));
    let sum = request(json!({"parent_hits": "sum"}));
    assert!(sum.contains(r#""parent_hits":"sum""#), "{sum}");
    assert_ne!(default, sum);
    assert_ne!(default, request(json!({"parent_hits": "collapsed"})));
}
