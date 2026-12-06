//! A weak cache hit only reorders the rows the fresh graph-augmented search
//! returned. A document only the cached list holds is never added, `score`
//! keeps its fresh value (cosine for a seed, decayed path score for a graph
//! hit), the fused value goes in `fused_score`, and what is stored is what
//! is returned, so a later assist cannot bring the document back either.

use std::collections::HashMap;

use super::tests::seeded_backend;
use super::*;
use cognigraph_cache::{CacheConfig, InMemoryCache, QueryCache};
use cognigraph_core::{GraphBackend, SearchHit};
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

fn request(query: &str, limit: usize) -> GraphAugmentedRequest {
    serde_json::from_value(json!({
        "query": query,
        "collection": "embeddings",
        "threshold": 0.0,
        "limit": limit,
    }))
    .unwrap()
}

/// The seeded graph (seed `entities/a`, reaching `b` and `c`) plus
/// `entities/z`, stored but not reachable from the seed.
async fn state(cache: Option<InMemoryCache>) -> AppState {
    let backend = seeded_backend().await;
    backend
        .create_document("entities", json!({"_key": "z", "name": "Zeta"}))
        .await
        .unwrap();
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
        document: json!({"document_id": id, "score": 1.0, "source": "graph-augmented"}),
        score: 1.0,
        source: Some("graph-augmented".into()),
    }
}

/// An entry for an earlier query at 70 degrees whose list holds
/// `entities/z` ahead of `entities/c`. A query at 35 degrees is 0.82
/// similar to it: a weak hit.
async fn earlier_entry(cache: &InMemoryCache, limit: usize) {
    let mut key = request("angle 70", limit).cache_key().unwrap();
    key.normalized_query = normalize_query("angle 70");
    cache
        .put_results(
            &key,
            Some(unit(70.0)),
            vec![hit("entities/z"), hit("entities/c")],
            None,
        )
        .await;
}

async fn search(state: &AppState, query: &str, limit: usize) -> Value {
    graph_augmented_search(State(state.clone()), Json(request(query, limit)))
        .await
        .unwrap_or_else(|_| panic!("graph-augmented search failed"))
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
    let cache = cache();
    earlier_entry(&cache, 10).await;
    let assisted = search(&state(Some(cache)).await, "angle 35", 10).await;

    assert_eq!(assisted["cached"], "assisted", "{assisted}");
    let mut found = ids(&assisted);
    found.sort();
    assert_eq!(
        found,
        ["entities/a", "entities/b", "entities/c"],
        "{assisted}"
    );
    assert_eq!(
        scores(&assisted),
        scores(&fresh),
        "score keeps its fresh value"
    );

    // The cached list ranks `c`, so it moves above `b`, which it tied.
    assert_eq!(ids(&fresh)[1..], ["entities/b", "entities/c"]);
    let order = ids(&assisted);
    let at = |id: &str| order.iter().position(|row| row == id).unwrap();
    assert!(at("entities/c") < at("entities/b"), "{assisted}");
    let fused: Vec<f64> = assisted["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["fused_score"].as_f64().unwrap())
        .collect();
    assert!(fused.windows(2).all(|pair| pair[0] >= pair[1]), "{fused:?}");
}

#[tokio::test]
async fn an_assist_reorders_only_the_rows_within_the_limit() {
    let fresh = search(&state(None).await, "angle 35", 2).await;
    assert_eq!(ids(&fresh), ["entities/a", "entities/b"]);
    let cache = cache();
    earlier_entry(&cache, 2).await;
    let assisted = search(&state(Some(cache)).await, "angle 35", 2).await;
    assert_eq!(assisted["cached"], "assisted", "{assisted}");
    let mut found = ids(&assisted);
    found.sort();
    assert_eq!(found, ["entities/a", "entities/b"], "{assisted}");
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
    assert_eq!(
        found,
        ["entities/a", "entities/b", "entities/c"],
        "{second}"
    );
}
