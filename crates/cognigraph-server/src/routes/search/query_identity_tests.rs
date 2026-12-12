//! A persistent cache of query vectors outlives a restart, and a restart is
//! when an operator turns input hints on or off. The model name and the
//! vector length stay the same, so only the query identity tells the
//! configurations apart: the first query under a new configuration is
//! embedded again, and an unchanged configuration still hits.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Json;
use cognigraph_cache::{CacheConfig, CacheStore, PersistentCache};
use cognigraph_embeddings::openai::OpenAiProvider;
use serde_json::{Value, json};

use super::embed_query_cached;

const MODEL: &str = "Qwen/Qwen3-Embedding-8B";

/// A local OpenAI-compatible endpoint: a text that carries the Qwen3 query
/// instruction embeds as `[0, 1]`, any other as `[1, 0]`. Answers its base
/// URL and the number of texts it embedded.
async fn endpoint() -> (String, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let app = axum::Router::new().route(
        "/v1/embeddings",
        axum::routing::post(move |Json(body): Json<Value>| {
            let counted = counted.clone();
            async move {
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                counted.fetch_add(inputs.len(), Ordering::SeqCst);
                let data: Vec<Value> = inputs
                    .iter()
                    .enumerate()
                    .map(|(index, text)| {
                        let hinted = text.as_str().is_some_and(|t| t.starts_with("Instruct:"));
                        let embedding = if hinted { [0.0, 1.0] } else { [1.0, 0.0] };
                        json!({"index": index, "embedding": embedding})
                    })
                    .collect();
                Json(json!({"data": data}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, calls)
}

fn provider(base: &str, hints: bool) -> OpenAiProvider {
    OpenAiProvider::new(String::new(), Some(base.into()), Some(MODEL.into()))
        .unwrap()
        .with_input_hints(hints)
}

async fn embed(provider: &OpenAiProvider, cache: &PersistentCache) -> Vec<f64> {
    embed_query_cached(provider, Some(cache), "rust")
        .await
        .unwrap()
}

fn open(path: &std::path::Path) -> PersistentCache {
    PersistentCache::open(
        CacheConfig {
            enabled: true,
            backend: CacheStore::Persistent,
            path: Some(path.display().to_string()),
            ..CacheConfig::default()
        },
        path,
    )
    .unwrap()
}

#[tokio::test]
async fn toggling_input_hints_across_a_restart_embeds_the_query_again() {
    let (base, calls) = endpoint().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.redb");
    let plain = provider(&base, false);
    let hinted = provider(&base, true);
    {
        let cache = open(&path);
        assert_eq!(embed(&plain, &cache).await, [1.0, 0.0]);
        assert_eq!(embed(&plain, &cache).await, [1.0, 0.0]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
    // Restart with hints on: same model, same dimension, new query marking.
    {
        let cache = open(&path);
        assert_eq!(embed(&hinted, &cache).await, [0.0, 1.0]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
    // Both configurations now hit their own vectors from the file.
    let cache = open(&path);
    assert_eq!(embed(&hinted, &cache).await, [0.0, 1.0]);
    assert_eq!(embed(&plain, &cache).await, [1.0, 0.0]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
