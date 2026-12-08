//! A weak cache hit only reorders the rows the fresh hybrid search
//! returned. A document only the cached list holds is never added, `score`
//! keeps the fused value of the fresh legs, the value with the cached term
//! goes in `fused_score`, and what is stored is what is returned, so a
//! later assist cannot bring the document back either.

use std::collections::HashMap;

use super::*;
use cognigraph_cache::{CacheConfig, InMemoryCache, QueryCache};
use cognigraph_core::{GraphBackend, SearchHit};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

fn unit(degrees: f64) -> Vec<f64> {
    let radians = degrees.to_radians();
    vec![radians.cos(), radians.sin()]
}

/// "angle N" embeds to the unit vector at N degrees.
struct AngleEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for AngleEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(texts
            .iter()
            .map(|text| unit(text.trim_start_matches("angle ").parse().unwrap_or(0.0)))
            .collect())
    }
}

fn request(query: &str, limit: usize) -> HybridSearchRequest {
    serde_json::from_value(json!({"query": query, "threshold": 0.0, "limit": limit})).unwrap()
}

/// `d2` ranks first on both legs for a query at 35 degrees and `d1` second;
/// `z` is stored but matches neither leg.
async fn state(cache: Option<InMemoryCache>) -> AppState {
    let backend = NativeBackend::new();
    for (key, content) in [
        ("d1", "angle filler filler"),
        ("d2", "angle angle angle"),
        ("z", "zeta"),
    ] {
        backend
            .create_document("documents", json!({"_key": key, "content": content}))
            .await
            .unwrap();
    }
    for (key, document, degrees) in [("e1", "documents/d1", 0.0), ("e2", "documents/d2", 20.0)] {
        backend
            .create_document(
                "embeddings",
                json!({"_key": key, "document_id": document, "embedding": unit(degrees)}),
            )
            .await
            .unwrap();
    }
    let state = AppState::new(backend).with_embedder(AngleEmbedder);
    match cache {
        Some(cache) => state.with_cache(cache),
        None => state,
    }
}

fn cache() -> InMemoryCache {
    InMemoryCache::new(CacheConfig {
        enabled: true,
        ..Default::default()
    })
}

fn hit(id: &str) -> SearchHit {
    SearchHit {
        document: json!({"document_id": id, "score": 0.02, "document": {"_id": id}}),
        score: 0.02,
        source: Some("hybrid".into()),
    }
}

/// An entry for an earlier query at 70 degrees whose list holds
/// `documents/z` ahead of `documents/d1`. A query at 35 degrees is 0.82
/// similar to it: a weak hit.
async fn earlier_entry(cache: &InMemoryCache, limit: usize) {
    let key = request("angle 70", limit).cache_key().unwrap();
    cache
        .put_results(
            &key,
            Some(unit(70.0)),
            vec![hit("documents/z"), hit("documents/d1")],
            None,
        )
        .await;
}

async fn search(state: &AppState, query: &str, limit: usize) -> Value {
    hybrid_search(State(state.clone()), Json(request(query, limit)))
        .await
        .unwrap_or_else(|_| panic!("hybrid search failed"))
        .0
}

fn ids(body: &Value) -> Vec<String> {
    body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["document_id"].as_str().unwrap().to_owned())
        .collect()
}

fn scores(body: &Value) -> HashMap<String, u64> {
    body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["document_id"].as_str().unwrap().to_owned(),
                row["score"].as_f64().unwrap().to_bits(),
            )
        })
        .collect()
}

#[tokio::test]
async fn an_assist_adds_no_cached_only_document_and_keeps_fresh_scores() {
    let fresh = search(&state(None).await, "angle 35", 10).await;
    assert_eq!(ids(&fresh), ["documents/d2", "documents/d1"]);
    let cache = cache();
    earlier_entry(&cache, 10).await;
    let assisted = search(&state(Some(cache)).await, "angle 35", 10).await;

    assert_eq!(assisted["cached"], "assisted", "{assisted}");
    // The cached list ranks `d1`, so it moves above `d2`; `z` is not added.
    assert_eq!(
        ids(&assisted),
        ["documents/d1", "documents/d2"],
        "{assisted}"
    );
    assert_eq!(
        scores(&assisted),
        scores(&fresh),
        "score keeps its fresh value"
    );
    for row in assisted["results"].as_array().unwrap() {
        assert!(
            row["fused_score"].as_f64().unwrap() > row["score"].as_f64().unwrap()
                || row["document_id"] == "documents/d2",
            "{row}"
        );
    }
}

#[tokio::test]
async fn an_assist_reorders_only_the_rows_within_the_limit() {
    let cache = cache();
    earlier_entry(&cache, 1).await;
    let assisted = search(&state(Some(cache)).await, "angle 35", 1).await;
    assert_eq!(assisted["cached"], "assisted", "{assisted}");
    assert_eq!(ids(&assisted), ["documents/d2"], "{assisted}");
}

#[tokio::test]
async fn the_stored_answer_is_the_rows_returned() {
    let cache = cache();
    earlier_entry(&cache, 10).await;
    let state = state(Some(cache)).await;
    let assisted = search(&state, "angle 35", 10).await;
    let repeat = search(&state, "angle 35", 10).await;
    assert_eq!(repeat["cached"], true, "{repeat}");
    assert_eq!(repeat["results"], assisted["results"]);
}

#[tokio::test]
async fn a_second_assist_from_a_stored_answer_adds_nothing_either() {
    let cache = cache();
    earlier_entry(&cache, 10).await;
    let state = state(Some(cache)).await;
    // Stored under "angle 35"; "angle 0" is 0.82 similar to it and only
    // 0.34 similar to the earlier entry, below the floor.
    search(&state, "angle 35", 10).await;
    let second = search(&state, "angle 0", 10).await;
    assert_eq!(second["cached"], "assisted", "{second}");
    let mut found = ids(&second);
    found.sort();
    assert_eq!(found, ["documents/d1", "documents/d2"], "{second}");
}
