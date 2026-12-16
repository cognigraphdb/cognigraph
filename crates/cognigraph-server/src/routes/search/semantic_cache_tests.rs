use super::*;
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::SearchHit;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

fn request(overrides: Value) -> SemanticSearchRequest {
    let mut wire = json!({"query": "needle", "collection": "models"});
    wire.as_object_mut()
        .unwrap()
        .extend(overrides.as_object().unwrap().clone());
    serde_json::from_value(wire).unwrap()
}

fn cache() -> InMemoryCache {
    InMemoryCache::new(CacheConfig {
        enabled: true,
        ..Default::default()
    })
}

#[tokio::test]
async fn semantic_parameters_and_optional_values_partition_all_cache_lookups() {
    let base = request(json!({}));
    let key = base.cache_key().unwrap();
    let cache = cache();
    cache
        .put_results(
            &key,
            Some(vec![1.0, 0.0]),
            vec![SearchHit {
                document: json!({"document_id": "models/original"}),
                score: 1.0,
                source: None,
            }],
            None,
        )
        .await;
    for (field, value) in [
        ("collection", json!("models;m=other")),
        ("threshold", json!(0.8)),
        ("limit", json!(3)),
        ("model_name", json!("")),
        ("model_name", json!("named;model=\"x\\y")),
    ] {
        let mut wire = json!({});
        wire[field] = value;
        let mut changed = request(wire);
        assert!(
            cache
                .get_results(&changed.cache_key().unwrap(), None)
                .await
                .is_none(),
            "{field}"
        );
        changed.query = "related".into();
        for vector in [[1.0, 0.0], [0.8, 0.6]] {
            assert!(
                cache
                    .get_results(&changed.cache_key().unwrap(), Some(&vector))
                    .await
                    .is_none(),
                "{field}"
            );
        }
    }
    assert_eq!(
        key,
        request(json!({"query": "  NEEDLE  ", "model_name": null}))
            .cache_key()
            .unwrap()
    );
    let mut explicit = serde_json::to_value(&base).unwrap();
    explicit["query"] = json!("needle");
    assert_eq!(key, request(explicit).cache_key().unwrap());
    let similar = request(json!({"query": "related"})).cache_key().unwrap();
    let hit = cache
        .get_results(&similar, Some(&[0.8, 0.6]))
        .await
        .unwrap();
    assert!((hit.similarity - 0.8).abs() < 1e-12);
}

struct SimilarEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for SimilarEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(texts
            .iter()
            .map(|text| {
                if *text == "tiny" {
                    vec![1e-37, 0.0]
                } else if *text == "related" {
                    vec![0.8, 0.6]
                } else {
                    vec![1.0, 0.0]
                }
            })
            .collect())
    }
}

fn ids(response: &Value) -> Vec<String> {
    let mut ids: Vec<_> = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["document_id"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn omitted_and_empty_model_filters_never_share_semantic_results() {
    for (left, right) in [(Value::Null, json!("")), (json!(""), Value::Null)] {
        for query in ["needle", "alias", "related"] {
            let backend = NativeBackend::new();
            for doc in [
                json!({"_key": "named", "model_name": "alpha", "embedding": [1.0, 0.0]}),
                json!({"_key": "empty", "model_name": "", "embedding": [1.0, 0.0]}),
                json!({"_key": "missing", "embedding": [1.0, 0.0]}),
            ] {
                backend.create_document("models", doc).await.unwrap();
            }
            let state = AppState::new(backend)
                .with_embedder(SimilarEmbedder)
                .with_cache(cache());
            let left = request(json!({"model_name": left}));
            let right = request(json!({"model_name": right, "query": query}));
            let expected = |req: &SemanticSearchRequest| {
                if req.model_name.is_some() {
                    vec!["models/empty".to_string()]
                } else {
                    vec![
                        "models/empty".to_string(),
                        "models/missing".to_string(),
                        "models/named".to_string(),
                    ]
                }
            };
            let warm = semantic_search(State(state.clone()), Json(left.clone()))
                .await
                .unwrap()
                .0;
            assert_eq!(ids(&warm), expected(&left));
            let mut alias = left.clone();
            alias.query = "alias".into();
            let strong = semantic_search(State(state.clone()), Json(alias))
                .await
                .unwrap()
                .0;
            assert_eq!(strong["cached"], true);
            assert_eq!(ids(&strong), expected(&left));
            let fresh = semantic_search(State(state.clone()), Json(right.clone()))
                .await
                .unwrap()
                .0;
            assert!(fresh.get("cached").is_none(), "{fresh}");
            assert_eq!(ids(&fresh), expected(&right));
            let repeat = semantic_search(State(state.clone()), Json(right))
                .await
                .unwrap()
                .0;
            assert_eq!(repeat["cached"], true);
            assert_eq!(repeat["results"], fresh["results"]);
            let mut similar = left.clone();
            similar.query = "related".into();
            let assisted = semantic_search(State(state.clone()), Json(similar.clone()))
                .await
                .unwrap()
                .0;
            assert_eq!(assisted["cached"], "assisted");
            assert_eq!(ids(&assisted), expected(&left));
            let repeat = semantic_search(State(state), Json(similar))
                .await
                .unwrap()
                .0;
            assert_eq!(repeat["cached"], true);
            assert_eq!(repeat["results"], assisted["results"]);
        }
    }
}

/// Maps a query to a unit vector at the angle (in degrees) named by its text,
/// so tests can place queries and documents at known cosine similarities.
struct AngleEmbedder;

fn unit(degrees: f64) -> Vec<f64> {
    let radians = degrees.to_radians();
    vec![radians.cos(), radians.sin()]
}

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for AngleEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(texts
            .iter()
            .map(|text| unit(text.trim_start_matches("angle ").parse().unwrap()))
            .collect())
    }
}

/// Documents at 60°, 25° and 0°. With threshold 0.9 (about 25.8°), a query at
/// 50° finds d60 and d25, one at 25° finds d25 and d0, one at 0° finds d0 and
/// d25. Queries 25° apart have similarity 0.906: above the 0.7 floor and below
/// the 0.97 strong threshold, so each later query is cache-assisted.
async fn angled_state() -> AppState {
    let backend = NativeBackend::new();
    for (key, degrees) in [("d60", 60.0), ("d25", 25.0), ("d0", 0.0)] {
        backend
            .create_document("angles", json!({"_key": key, "embedding": unit(degrees)}))
            .await
            .unwrap();
    }
    AppState::new(backend)
        .with_embedder(AngleEmbedder)
        .with_cache(cache())
}

async fn search_at(state: &AppState, degrees: f64, limit: usize) -> Value {
    let req: SemanticSearchRequest = serde_json::from_value(json!({
        "query": format!("angle {degrees}"),
        "collection": "angles",
        "threshold": 0.9,
        "limit": limit,
    }))
    .unwrap();
    semantic_search(State(state.clone()), Json(req))
        .await
        .unwrap()
        .0
}

fn doc_angle(id: &str) -> f64 {
    match id {
        "angles/d60" => 60.0,
        "angles/d25" => 25.0,
        "angles/d0" => 0.0,
        other => panic!("unexpected document {other}"),
    }
}

/// Every row is a document the fresh search would return for this query:
/// its `score` is the cosine similarity to the query, at or above threshold.
fn assert_cosine_rows(response: &Value, query_degrees: f64) {
    for row in response["results"].as_array().unwrap() {
        let id = row["document_id"].as_str().unwrap();
        let cosine = (query_degrees - doc_angle(id)).to_radians().cos();
        let score = row["score"].as_f64().unwrap();
        assert!(
            cosine >= 0.9,
            "{id} is below the threshold for {query_degrees}°: {response}"
        );
        assert!(
            (score - cosine).abs() < 1e-9,
            "{id} score {score} is not its cosine {cosine}: {response}"
        );
    }
}

#[tokio::test]
async fn assisted_search_never_returns_a_cached_only_row_below_the_threshold() {
    let state = angled_state().await;
    let first = search_at(&state, 50.0, 10).await;
    assert!(first.get("cached").is_none(), "{first}");
    assert_eq!(ids(&first), ["angles/d25", "angles/d60"]);

    // d60 is in the cached list but 35° from this query (cosine 0.82).
    let assisted = search_at(&state, 25.0, 10).await;
    assert_eq!(assisted["cached"], "assisted", "{assisted}");
    assert_eq!(ids(&assisted), ["angles/d0", "angles/d25"]);
    assert_eq!(assisted["count"], 2, "{assisted}");
    assert_cosine_rows(&assisted, 25.0);
    for row in assisted["results"].as_array().unwrap() {
        assert!(row["fused_score"].as_f64().unwrap() > 0.0, "{assisted}");
    }
}

#[tokio::test]
async fn second_generation_assist_does_not_inherit_rows_from_the_first_query() {
    let state = angled_state().await;
    search_at(&state, 50.0, 10).await;
    let second = search_at(&state, 25.0, 10).await;
    assert_eq!(second["cached"], "assisted", "{second}");

    // 0° is 50° from the first query (below the floor) and 25° from the
    // second, so only the second query's stored entry can assist it.
    let third = search_at(&state, 0.0, 10).await;
    assert_eq!(third["cached"], "assisted", "{third}");
    assert_eq!(ids(&third), ["angles/d0", "angles/d25"]);
    assert_cosine_rows(&third, 0.0);

    // What the second query stored, served back on an exact repeat, meets the
    // same rule.
    let repeat = search_at(&state, 25.0, 10).await;
    assert_eq!(repeat["cached"], true, "{repeat}");
    assert_eq!(repeat["results"], second["results"]);
    assert_cosine_rows(&repeat, 25.0);
}

#[tokio::test]
async fn assisted_search_does_not_pad_a_large_limit_from_the_cache() {
    let state = angled_state().await;
    search_at(&state, 50.0, 3).await;
    let assisted = search_at(&state, 25.0, 3).await;
    assert_eq!(assisted["cached"], "assisted", "{assisted}");
    assert_eq!(assisted["count"], 2, "{assisted}");
    assert_eq!(ids(&assisted), ["angles/d0", "angles/d25"]);
}

fn row(id: Option<&str>, score: f64) -> Value {
    json!({"document_id": id, "score": score, "document": null})
}

fn cached_hit(id: &str) -> SearchHit {
    SearchHit {
        document: json!({"document_id": id}),
        score: 1.0,
        source: Some("semantic".into()),
    }
}

fn order(rows: &[Value]) -> Vec<Option<&str>> {
    rows.iter().map(|r| r["document_id"].as_str()).collect()
}

#[test]
fn a_strong_cache_signal_lifts_a_fresh_row_without_changing_its_score() {
    let rows = vec![row(Some("c/a"), 0.95), row(Some("c/b"), 0.91)];
    let ordered = assist_order(rows, &[cached_hit("c/b")], 2.0);
    assert_eq!(order(&ordered), [Some("c/b"), Some("c/a")]);
    assert_eq!(ordered[0]["score"], 0.91);
    assert!(
        ordered[0]["fused_score"].as_f64().unwrap() > ordered[1]["fused_score"].as_f64().unwrap()
    );
}

#[test]
fn a_weak_cache_signal_leaves_the_fresh_order() {
    let rows = vec![row(Some("c/a"), 0.95), row(Some("c/b"), 0.91)];
    let ordered = assist_order(rows, &[cached_hit("c/b")], 0.01);
    assert_eq!(order(&ordered), [Some("c/a"), Some("c/b")]);
}

#[test]
fn cached_only_documents_and_rows_without_ids_neither_appear_nor_vanish() {
    let rows = vec![row(None, 0.99), row(Some("c/a"), 0.95)];
    let cached = [cached_hit("c/ghost"), cached_hit(""), cached_hit("c/a")];
    let ordered = assist_order(rows, &cached, 1.0);
    assert_eq!(ordered.len(), 2, "{ordered:?}");
    assert!(order(&ordered).contains(&None));
    assert!(!order(&ordered).contains(&Some("c/ghost")));
}

#[test]
fn equal_fused_scores_keep_the_fresh_order_and_an_empty_cache_changes_nothing() {
    let rows: Vec<_> = (0..5).map(|i| row(Some(&format!("c/{i}")), 0.9)).collect();
    let ordered = assist_order(rows.clone(), &[], 1.0);
    assert_eq!(order(&ordered), order(&rows));
    assert!(assist_order(Vec::new(), &[cached_hit("c/0")], 1.0).is_empty());
}

#[tokio::test]
async fn query_range_checked_before_embedding_cache_or_result_lookup() {
    use cognigraph_embeddings::EmbeddingProvider;
    let cache = cache();
    let identity = SimilarEmbedder.query_identity();
    assert!(
        embed_query_cached(&SimilarEmbedder, Some(&cache), "tiny")
            .await
            .is_err()
    );
    assert!(cache.get_embedding("tiny", &identity).await.is_none());
    cache
        .put_embedding("cached", &identity, vec![1e-37, 0.0])
        .await;
    assert!(
        embed_query_cached(&SimilarEmbedder, Some(&cache), "cached")
            .await
            .is_err()
    );
    cache.put_embedding("zero", &identity, vec![0.0, 0.0]).await;
    assert_eq!(
        embed_query_cached(&SimilarEmbedder, Some(&cache), "zero")
            .await
            .unwrap(),
        vec![0.0, 0.0]
    );
}
