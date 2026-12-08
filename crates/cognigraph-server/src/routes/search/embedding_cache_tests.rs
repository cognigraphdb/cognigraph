//! The search path keys cached query embeddings on the exact text and never
//! replays or stores a vector whose length the provider would not produce.

use std::sync::atomic::{AtomicUsize, Ordering};

use cognigraph_cache::{CacheConfig, InMemoryCache, QueryCache};

use super::embed_query_cached;

/// A three-dimensional provider that counts its calls; `answer` is what it
/// returns for every text.
struct Counting {
    calls: AtomicUsize,
    answer: Vec<f64>,
}

impl Counting {
    fn new(answer: Vec<f64>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            answer,
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Counting {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(texts.iter().map(|_| self.answer.clone()).collect())
    }
    fn dimension(&self) -> Option<usize> {
        Some(3)
    }
    fn model_name(&self) -> &str {
        "counting"
    }
}

fn cache() -> InMemoryCache {
    InMemoryCache::new(CacheConfig {
        enabled: true,
        ..CacheConfig::default()
    })
}

#[tokio::test]
async fn a_cached_vector_of_another_dimension_is_a_miss_and_is_replaced() {
    let cache = cache();
    cache.put_embedding("q", "counting", vec![1.0, 0.0]).await;
    let embedder = Counting::new(vec![1.0, 0.0, 0.0]);
    let vector = embed_query_cached(&embedder, Some(&cache), "q")
        .await
        .unwrap();
    assert_eq!(vector, vec![1.0, 0.0, 0.0]);
    assert_eq!(embedder.calls(), 1);
    embed_query_cached(&embedder, Some(&cache), "q")
        .await
        .unwrap();
    assert_eq!(
        embedder.calls(),
        1,
        "the replacement is served from the cache"
    );
}

#[tokio::test]
async fn a_provider_vector_of_the_wrong_length_is_not_cached() {
    for answer in [vec![], vec![1.0, 0.0]] {
        let cache = cache();
        let embedder = Counting::new(answer.clone());
        let _ = embed_query_cached(&embedder, Some(&cache), "q").await;
        assert_eq!(
            cache.get_embedding("q", "counting").await,
            None,
            "{answer:?}"
        );
    }
}

#[tokio::test]
async fn casing_variants_are_embedded_separately() {
    let cache = cache();
    let embedder = Counting::new(vec![1.0, 0.0, 0.0]);
    embed_query_cached(&embedder, Some(&cache), "IT strategy")
        .await
        .unwrap();
    embed_query_cached(&embedder, Some(&cache), "it strategy")
        .await
        .unwrap();
    assert_eq!(embedder.calls(), 2);
    embed_query_cached(&embedder, Some(&cache), "IT strategy")
        .await
        .unwrap();
    assert_eq!(embedder.calls(), 2);
}
