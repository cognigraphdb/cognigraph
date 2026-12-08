//! A search embeds its query text as a query, so a provider with input hints
//! on marks it the way its model expects.

use std::sync::Mutex;

use cognigraph_embeddings::InputKind;

use super::embed_query_cached;

/// Records the kind of every call; `None` for a plain `embed`.
#[derive(Default)]
struct Recording(Mutex<Vec<Option<InputKind>>>);

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Recording {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        self.0.lock().unwrap().push(None);
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }
    async fn embed_as(&self, texts: &[&str], kind: InputKind) -> anyhow::Result<Vec<Vec<f64>>> {
        self.0.lock().unwrap().push(Some(kind));
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }
}

#[tokio::test]
async fn the_search_query_is_embedded_as_a_query() {
    let embedder = Recording::default();
    embed_query_cached(&embedder, None, "dose").await.unwrap();
    assert_eq!(*embedder.0.lock().unwrap(), [Some(InputKind::Query)]);
}
