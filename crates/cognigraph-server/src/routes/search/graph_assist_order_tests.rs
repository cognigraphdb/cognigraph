//! A fresh graph-augmented answer is sorted by `score`. A cache-assisted
//! answer is sorted by `fused_score` instead: the cached list adds rank
//! weight to the rows it also holds, so a row with a lower `score` can come
//! first: here the first two hits, with distinct scores, swap. `score` keeps
//! its fresh value in both.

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

fn request(query: &str) -> GraphAugmentedRequest {
    serde_json::from_value(json!({
        "query": query,
        "collection": "embeddings",
        "edge_collection": "weighted",
        "threshold": 0.0,
    }))
    .unwrap()
}

/// The seed `entities/a` reaches `b` over an edge of confidence 0.9 and `c`
/// over one of 0.5, so the two graph hits have distinct scores.
async fn state(cache: Option<InMemoryCache>) -> AppState {
    let backend = seeded_backend().await;
    for (to, confidence) in [("entities/b", 0.9), ("entities/c", 0.5)] {
        backend
            .upsert_edge(
                "weighted",
                "entities/a",
                to,
                "SUPPLIES",
                json!({"confidence": confidence}),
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

async fn search(state: &AppState, query: &str) -> Value {
    graph_augmented_search(State(state.clone()), Json(request(query)))
        .await
        .unwrap_or_else(|_| panic!("graph-augmented search failed"))
        .0
}

fn column(body: &Value, field: &str) -> Vec<f64> {
    body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[field].as_f64().unwrap())
        .collect()
}

fn ids(body: &Value) -> Vec<String> {
    body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["document_id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn an_assisted_answer_is_sorted_by_fused_score_not_score() {
    // Fresh: three distinct scores, in descending order, no fused score.
    let fresh = search(&state(None).await, "angle 35").await;
    assert_eq!(
        ids(&fresh),
        ["entities/a", "entities/b", "entities/c"],
        "{fresh}"
    );
    let fresh_scores = column(&fresh, "score");
    assert!(
        fresh_scores.windows(2).all(|pair| pair[0] > pair[1]),
        "{fresh}"
    );
    assert!(fresh["results"][0].get("fused_score").is_none(), "{fresh}");

    // An earlier query 35 degrees away cached `b` first: a weak hit.
    let cache = InMemoryCache::new(CacheConfig {
        enabled: true,
        ..Default::default()
    });
    let mut key = request("angle 70").cache_key().unwrap();
    key.normalized_query = normalize_query("angle 70");
    let hit = SearchHit {
        document: json!({"document_id": "entities/b", "score": 1.0}),
        score: 1.0,
        source: Some("graph-augmented".into()),
    };
    cache
        .put_results(&key, Some(unit(70.0)), vec![hit], None)
        .await;
    let assisted_state = state(Some(cache)).await;
    let assisted = search(&assisted_state, "angle 35").await;
    assert_eq!(assisted["cached"], "assisted", "{assisted}");

    // `b` now precedes the seed `a` although its score is lower, the
    // scores are the fresh ones, and the rows descend by `fused_score`.
    assert_eq!(
        ids(&assisted),
        ["entities/b", "entities/a", "entities/c"],
        "{assisted}"
    );
    let score = |body: &Value, id: &str| {
        body["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["document_id"] == id)
            .unwrap()["score"]
            .as_f64()
            .unwrap()
    };
    for id in ["entities/a", "entities/b", "entities/c"] {
        assert_eq!(score(&assisted, id), score(&fresh, id), "{id}");
    }
    assert!(score(&assisted, "entities/b") < score(&assisted, "entities/a"));
    let fused = column(&assisted, "fused_score");
    assert!(fused.windows(2).all(|pair| pair[0] >= pair[1]), "{fused:?}");

    // The assisted rows are what was stored: an exact repeat serves them in
    // the same order, `fused_score` included.
    let repeat = search(&assisted_state, "angle 35").await;
    assert_eq!(repeat["cached"], true, "{repeat}");
    assert_eq!(repeat["results"], assisted["results"]);
}
