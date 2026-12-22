//! Texts sent to `/api/documents/embed` are stored and searched against, so
//! they are embedded as documents.

use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::State;
use cognigraph_embeddings::InputKind;
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::{EmbedBatchRequest, embed_documents};
use crate::state::AppState;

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
async fn embedded_document_texts_are_embedded_as_documents() {
    let embedder = Arc::new(Recording::default());
    let mut state = AppState::new(NativeBackend::new());
    state.embedder = Some(embedder.clone());
    let _ = embed_documents(
        State(state),
        Json(EmbedBatchRequest {
            collection: "documents".into(),
            items: vec![
                json!({"_key": "a", "text": "alpha"}),
                json!({"_key": "b", "text": "beta"}),
            ],
            text_field: "text".into(),
            embedding_field: "embedding".into(),
            batch_size: 1,
            upsert: false,
            update: false,
            expected: None,
        }),
    )
    .await
    .unwrap_or_else(|_| panic!("embedding failed"));
    assert_eq!(
        *embedder.0.lock().unwrap(),
        [Some(InputKind::Document), Some(InputKind::Document)]
    );
}
