//! A document embedded through the embed route reads back over the document
//! routes with the read-only `_vector` marker and no `embedding`, and a PUT
//! of what was read keeps the stored vector.

use axum::Json;
use axum::extract::{Path, State};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::{DocPath, EmbedBatchRequest, embed_documents, get_document, replace_document};
use crate::state::AppState;

struct Fixed;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Fixed {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0, 0.5]; texts.len()])
    }
}

fn path(key: &str) -> Path<DocPath> {
    Path(DocPath {
        collection: "documents".into(),
        key: key.into(),
    })
}

async fn read(state: &AppState, key: &str) -> Value {
    let Json(doc) = get_document(State(state.clone()), path(key)).await.unwrap();
    doc
}

async fn stored_vector(state: &AppState, key: &str) -> Value {
    state.backend.export_snapshot().await.unwrap()["collections"]["documents"]["documents"][key]
        ["embedding"]
        .clone()
}

#[tokio::test]
async fn an_embedded_document_reads_back_marked_and_a_put_of_it_keeps_the_vector() {
    let state = AppState::new(NativeBackend::new()).with_embedder(Fixed);
    let Json(_embedded) = embed_documents(
        State(state.clone()),
        Json(EmbedBatchRequest {
            collection: "documents".into(),
            items: vec![
                json!({"_key": "a", "text": "alpha"}),
                json!({"_key": "b", "text": "beta"}),
            ],
            text_field: "text".into(),
            embedding_field: "embedding".into(),
            batch_size: 2,
            upsert: false,
            update: false,
            expected: None,
        }),
    )
    .await
    .unwrap();

    let doc = read(&state, "a").await;
    assert_eq!(doc["_vector"], json!({"dimension": 3}), "{doc}");
    assert!(doc.get("embedding").is_none(), "{doc}");

    let mut edited = doc.clone();
    edited["text"] = json!("alpha, edited");
    let Json(replaced) = replace_document(State(state.clone()), path("a"), Json(edited))
        .await
        .unwrap();
    assert_eq!(replaced["_vector"], json!({"dimension": 3}), "{replaced}");
    assert_eq!(stored_vector(&state, "a").await, json!([1.0, 0.0, 0.5]));
    assert_eq!(read(&state, "a").await["text"], "alpha, edited");
}
