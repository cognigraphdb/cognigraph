//! Under the default `bm25_weight_mode: evidence` the BM25 leg counts by
//! the evidence its own result shows: the caller's `bm25_weight` scaled by
//! the share of the query's term weight the collection's vocabulary knows,
//! down to no weight at all, when the leg contributes no row. The weight
//! applied and the coverage are reported with the result.

use super::*;
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// Three documents; only `a` and `b` have vectors. The vector leg ranks `b`
/// first and `a` second. `c` can only be found by its text.
async fn backend() -> NativeBackend {
    let backend = NativeBackend::new();
    for (key, content) in [
        ("a", "aspirin pain relief"),
        ("b", "ibuprofen swelling"),
        ("c", "paracetamol fever"),
    ] {
        backend
            .create_document("documents", json!({"_key": key, "content": content}))
            .await
            .unwrap();
    }
    for (key, parent, vector) in [("b1", "b", [1.0, 0.0]), ("a1", "a", [0.6, 0.8])] {
        backend
            .create_document(
                "embeddings",
                json!({"_key": key, "document_id": format!("documents/{parent}"), "embedding": vector}),
            )
            .await
            .unwrap();
    }
    backend
}

async fn state() -> AppState {
    AppState::new(backend().await).with_embedder(FixedEmbedder)
}

async fn search(state: &AppState, query: &str, extra: Value) -> Value {
    let mut body = json!({"query": query, "threshold": 0.0, "limit": 10});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let request: HybridSearchRequest = serde_json::from_value(body).unwrap();
    hybrid_search(State(state.clone()), Json(request))
        .await
        .unwrap_or_else(|_| panic!("hybrid search failed"))
        .0
}

fn rows(answer: &Value) -> Vec<(String, f64)> {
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

fn rrf(weight: f64, rank: usize) -> f64 {
    weight / (60.0 + rank as f64 + 1.0)
}

fn assert_rows(actual: &[(String, f64)], expected: &[(&str, f64)]) {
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

fn vector_only() -> [(&'static str, f64); 2] {
    [("documents/b", rrf(0.5, 0)), ("documents/a", rrf(0.5, 1))]
}

#[tokio::test]
async fn a_known_single_term_keeps_the_full_weight() {
    let state = state().await;
    let answer = search(&state, "aspirin", json!({})).await;
    assert_eq!(answer["bm25_weight_applied"], json!(0.5), "{answer}");
    assert_eq!(answer["bm25_term_coverage"], json!(1.0), "{answer}");
    assert_rows(
        &rows(&answer),
        &[
            ("documents/a", rrf(0.5, 0) + rrf(0.5, 1)),
            ("documents/b", rrf(0.5, 0)),
        ],
    );
}

/// Every term missing from the vocabulary: the BM25 result is empty and the
/// leg weighs nothing.
#[tokio::test]
async fn unknown_terms_drop_the_leg() {
    let state = state().await;
    for query in ["aspirina", "remédio para dor de cabeça"] {
        let answer = search(&state, query, json!({})).await;
        assert_eq!(answer["bm25_weight_applied"], json!(0.0), "{answer}");
        assert_eq!(answer["bm25_term_coverage"], json!(0.0), "{answer}");
        assert_rows(&rows(&answer), &vector_only());
    }
}

/// A leg that weighs nothing adds no rows: a document only the text found
/// does not come back with a zero score.
#[tokio::test]
async fn weak_evidence_keeps_text_only_rows_out() {
    let state = state().await;
    let answer = search(&state, "paracetamol para a dor de cabeça", json!({})).await;
    let coverage = answer["bm25_term_coverage"].as_f64().unwrap();
    assert!(coverage > 0.0 && coverage <= 0.5, "{answer}");
    assert_eq!(answer["bm25_weight_applied"], json!(0.0), "{answer}");
    assert_rows(&rows(&answer), &vector_only());

    let fixed = search(
        &state,
        "paracetamol para a dor de cabeça",
        json!({"bm25_weight_mode": "fixed"}),
    )
    .await;
    assert_eq!(fixed["bm25_weight_applied"], json!(0.5), "{fixed}");
    assert!(
        rows(&fixed).iter().any(|(id, _)| id == "documents/c"),
        "{fixed}"
    );
}

/// Some missing words lower the weight without dropping the leg: the
/// caller's weight times the evidence factor of the reported coverage.
#[tokio::test]
async fn partial_evidence_scales_the_caller_weight() {
    let state = state().await;
    let answer = search(&state, "aspirin pain relief zyzzyva", json!({})).await;
    let coverage = answer["bm25_term_coverage"].as_f64().unwrap();
    assert!(coverage > 0.5 && coverage < 1.0, "{answer}");
    let applied = answer["bm25_weight_applied"].as_f64().unwrap();
    let expected = 0.5 * (2.0 * coverage - 1.0);
    assert!((applied - expected).abs() < 1e-12, "{answer}");
    assert_rows(
        &rows(&answer),
        &[
            ("documents/a", rrf(applied, 0) + rrf(0.5, 1)),
            ("documents/b", rrf(0.5, 0)),
        ],
    );
}

/// The caller's weight is the upper bound: evidence never raises it.
#[tokio::test]
async fn a_caller_weight_below_the_derived_one_is_kept() {
    let state = state().await;
    let answer = search(&state, "aspirin", json!({"bm25_weight": 0.1})).await;
    assert_eq!(answer["bm25_weight_applied"], json!(0.1), "{answer}");
    assert_rows(
        &rows(&answer),
        &[
            ("documents/a", rrf(0.1, 0) + rrf(0.5, 1)),
            ("documents/b", rrf(0.5, 0)),
        ],
    );
}

/// A caller's 0 removes the leg even when every term is known, in either
/// mode.
#[tokio::test]
async fn a_caller_zero_removes_the_leg() {
    let state = state().await;
    for mode in ["evidence", "fixed"] {
        let answer = search(
            &state,
            "paracetamol",
            json!({"bm25_weight": 0.0, "bm25_weight_mode": mode}),
        )
        .await;
        assert_eq!(answer["bm25_weight_applied"], json!(0.0), "{answer}");
        assert_rows(&rows(&answer), &vector_only());
    }
}

/// An empty documents collection: no BM25 hits, no vocabulary, no weight.
#[tokio::test]
async fn an_empty_text_collection_weighs_nothing() {
    let backend = backend().await;
    backend
        .ensure_collection("empty", CollectionType::Document)
        .await
        .unwrap();
    let state = AppState::new(backend).with_embedder(FixedEmbedder);
    let answer = search(&state, "aspirin", json!({"documents_collection": "empty"})).await;
    assert_eq!(answer["bm25_weight_applied"], json!(0.0), "{answer}");
    assert_eq!(answer["bm25_term_coverage"], json!(0.0), "{answer}");
    assert_rows(&rows(&answer), &vector_only());
}

/// Evidence weighting applies the same way whichever `parent_hits` mode
/// counts the vector leg: unknown terms leave the vector-only ranking of
/// that mode, known terms keep the caller's weight.
#[tokio::test]
async fn every_parent_hits_mode_weighs_by_evidence() {
    let state = state().await;
    for mode in ["sum", "best", "collapsed"] {
        let unknown = search(&state, "aspirina", json!({"parent_hits": mode})).await;
        let vector = search(
            &state,
            "aspirina",
            json!({"parent_hits": mode, "bm25_weight": 0.0}),
        )
        .await;
        assert_eq!(unknown["bm25_weight_applied"], json!(0.0), "{mode}");
        assert_eq!(rows(&unknown), rows(&vector), "{mode}");
        let known = search(&state, "aspirin", json!({"parent_hits": mode})).await;
        assert_eq!(known["bm25_weight_applied"], json!(0.5), "{mode}");
        assert_eq!(rows(&known)[0].0, "documents/a", "{mode}");
    }
}

/// A result served from the cache reports the weight it was fused with.
#[tokio::test]
async fn a_cached_answer_reports_its_weight() {
    let cache = InMemoryCache::new(CacheConfig {
        enabled: true,
        ..Default::default()
    });
    let state = AppState::new(backend().await)
        .with_embedder(FixedEmbedder)
        .with_cache(cache);
    let fresh = search(&state, "aspirina", json!({})).await;
    let cached = search(&state, "aspirina", json!({})).await;
    assert_eq!(cached["cached"], json!(true), "{cached}");
    assert_eq!(cached["bm25_weight_applied"], json!(0.0), "{cached}");
    assert_eq!(cached["bm25_term_coverage"], json!(0.0), "{cached}");
    assert_eq!(rows(&cached), rows(&fresh));
}

/// A write that teaches the collection the query's word changes the weight
/// the next search applies: the answer fused before the write is not served.
#[tokio::test]
async fn a_write_changes_the_weight_of_the_next_search() {
    let cache = InMemoryCache::new(CacheConfig {
        enabled: true,
        ..Default::default()
    });
    let state = AppState::new(backend().await)
        .with_embedder(FixedEmbedder)
        .with_cache(cache);
    let before = search(&state, "naproxen", json!({})).await;
    assert_eq!(before["bm25_weight_applied"], json!(0.0), "{before}");
    state
        .backend
        .create_document("documents", json!({"_key": "d", "content": "naproxen"}))
        .await
        .unwrap();
    // Every write route flushes the result cache this way.
    state.invalidate_search_results().await;
    let after = search(&state, "naproxen", json!({})).await;
    assert!(after.get("cached").is_none(), "{after}");
    assert_eq!(after["bm25_weight_applied"], json!(0.5), "{after}");
    // The new document now has the BM25 leg's first rank (it ties with
    // the vector leg's first, `documents/b`).
    assert!(
        rows(&after).contains(&("documents/d".to_owned(), rrf(0.5, 0))),
        "{after}"
    );
}

/// The mode is part of the cache key, always written: an answer fused with
/// a fixed weight never answers an evidence-weighted search, and keys from
/// before the mode existed match neither.
#[test]
fn the_mode_partitions_the_cache_key() {
    let evidence: HybridSearchRequest = serde_json::from_value(json!({"query": "x"})).unwrap();
    let fixed: HybridSearchRequest =
        serde_json::from_value(json!({"query": "x", "bm25_weight_mode": "fixed"})).unwrap();
    let evidence_key = evidence.cache_key().unwrap();
    assert_ne!(evidence_key, fixed.cache_key().unwrap());
    assert!(
        evidence_key
            .params
            .contains("\"bm25_weight_mode\":\"evidence\""),
        "{}",
        evidence_key.params
    );
}
