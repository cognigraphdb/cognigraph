//! The embedding pipeline stops calling the provider once the request has
//! failed or gone away, refuses field names that would overwrite the text
//! or a system field, and decides insert or update inside the batch.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use cognigraph_core::CogniGraphError;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::{EMBED_CONCURRENCY, EmbedBatchRequest, embed_documents};
use crate::state::AppState;

/// Counts the provider calls that start. A batch whose text is "fail"
/// fails at once; every other batch answers after `delay`.
struct Counting {
    started: Arc<AtomicUsize>,
    delay: Duration,
}

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Counting {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        self.started.fetch_add(1, Ordering::SeqCst);
        if texts.contains(&"fail") {
            anyhow::bail!("provider answered 400");
        }
        tokio::time::sleep(self.delay).await;
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

fn state(delay: Duration) -> (AppState, Arc<AtomicUsize>) {
    let started = Arc::new(AtomicUsize::new(0));
    let state = AppState::new(NativeBackend::new()).with_embedder(Counting {
        started: started.clone(),
        delay,
    });
    (state, started)
}

fn request(items: Vec<Value>) -> EmbedBatchRequest {
    EmbedBatchRequest {
        collection: "documents".into(),
        items,
        text_field: "text".into(),
        embedding_field: "embedding".into(),
        batch_size: 1,
        upsert: false,
        update: false,
        expected: None,
    }
}

/// Forty one-item batches; the first one's text is `first`.
fn items(first: &str) -> Vec<Value> {
    (0..40)
        .map(|index| {
            let text = if index == 0 {
                first.to_string()
            } else {
                format!("text {index}")
            };
            json!({"_key": format!("k{index}"), "text": text})
        })
        .collect()
}

async fn stored(state: &AppState) -> usize {
    state
        .backend
        .list_documents("documents", Some(100), None)
        .await
        .map(|documents| documents.len())
        .unwrap_or(0)
}

#[tokio::test(start_paused = true)]
async fn a_failed_batch_stops_further_provider_calls() {
    let (state, started) = state(Duration::from_millis(100));
    let error = embed_documents(State(state.clone()), Json(request(items("fail"))))
        .await
        .unwrap_err();
    assert!(
        matches!(
            error.0,
            CogniGraphError::ProviderUnavailable {
                provider: "embedding"
            }
        ),
        "{error:?}"
    );
    // Long enough for every queued batch to have started had it been left
    // running (four at a time, 100 ms each).
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        started.load(Ordering::SeqCst) <= EMBED_CONCURRENCY,
        "{} provider calls started",
        started.load(Ordering::SeqCst)
    );
    assert_eq!(stored(&state).await, 0);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_request_stops_further_provider_calls() {
    let (state, started) = state(Duration::from_millis(100));
    let request = embed_documents(State(state.clone()), Json(request(items("text 0"))));
    assert!(
        tokio::time::timeout(Duration::from_millis(30), request)
            .await
            .is_err()
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(started.load(Ordering::SeqCst), EMBED_CONCURRENCY);
    assert_eq!(stored(&state).await, 0);
}

#[tokio::test]
async fn all_batches_still_run_and_store_in_order() {
    let (state, started) = state(Duration::from_millis(1));
    let Json(response) = embed_documents(State(state.clone()), Json(request(items("text 0"))))
        .await
        .unwrap();
    assert_eq!(response["stored"], 40);
    assert_eq!(response["batches"], 40);
    assert_eq!(started.load(Ordering::SeqCst), 40);
    let keys: Vec<String> = (0..40).map(|index| format!("k{index}")).collect();
    assert_eq!(response["keys"], json!(keys));
}

#[tokio::test]
async fn embedding_field_names_that_overwrite_are_refused_before_any_call() {
    let (state, started) = state(Duration::ZERO);
    for (text_field, embedding_field) in [
        ("text", "text"),
        ("body", "body"),
        ("text", "_key"),
        ("text", "_id"),
        ("text", "_from"),
        ("text", "_anything"),
        ("text", "created_at"),
        ("text", "updated_at"),
        ("text", ""),
        ("text", "  "),
    ] {
        let mut request = request(vec![json!({"text": "a", "body": "b"})]);
        request.text_field = text_field.into();
        request.embedding_field = embedding_field.into();
        let error = embed_documents(State(state.clone()), Json(request))
            .await
            .unwrap_err();
        assert!(
            matches!(error.0, CogniGraphError::ValidationError(_)),
            "{text_field} -> {embedding_field:?}: {error:?}"
        );
    }
    assert_eq!(started.load(Ordering::SeqCst), 0);

    // An ordinary distinct name is accepted.
    let mut request = request(vec![json!({"text": "a"})]);
    request.embedding_field = "vector".into();
    let Json(response) = embed_documents(State(state.clone()), Json(request))
        .await
        .unwrap();
    assert_eq!(response["stored"], 1);
    assert_eq!(started.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn upsert_inserts_new_keys_and_merges_repeats_within_one_request() {
    let (state, _) = state(Duration::ZERO);
    state
        .backend
        .create_document("documents", json!({"_key": "old", "kept": true}))
        .await
        .unwrap();
    let mut request = request(vec![
        json!({"_key": "old", "text": "a"}),
        json!({"_key": "new", "text": "b", "first": true}),
        json!({"_key": "new", "text": "c"}),
        json!({"text": "no key"}),
    ]);
    request.upsert = true;
    let Json(response) = embed_documents(State(state.clone()), Json(request))
        .await
        .unwrap();
    assert_eq!(response["stored"], 4, "{response}");

    let old = state
        .backend
        .get_document("documents", "old")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old["kept"], true);
    assert_eq!(old["text"], "a");
    let new = state
        .backend
        .get_document("documents", "new")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(new["text"], "c");
    assert_eq!(new["first"], true, "{new}");
    assert_eq!(stored(&state).await, 3);
}

/// Answers once the test lets it, so the store can change in between.
struct Held(Arc<tokio::sync::Semaphore>);

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Held {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        self.0.acquire().await?.forget();
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

#[tokio::test]
async fn an_update_does_not_bring_back_a_document_deleted_meanwhile() {
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let state = AppState::new(NativeBackend::new()).with_embedder(Held(gate.clone()));
    for key in ["kept", "deleted"] {
        state
            .backend
            .create_document("documents", json!({"_key": key, "title": key}))
            .await
            .unwrap();
    }
    let mut request = request(vec![
        json!({"_key": "kept", "text": "a"}),
        json!({"_key": "deleted", "text": "b"}),
    ]);
    request.batch_size = 2;
    request.update = true;
    let embedding = tokio::spawn(embed_documents(State(state.clone()), Json(request)));
    tokio::task::yield_now().await;
    state
        .backend
        .delete_document("documents", "deleted")
        .await
        .unwrap();
    gate.add_permits(1);
    let error = embedding.await.unwrap().unwrap_err();
    assert!(
        matches!(&error.0, CogniGraphError::DocumentNotFound { key, .. } if key == "deleted"),
        "{error:?}"
    );
    // Nothing of the batch was stored.
    let rows = state
        .backend
        .list_documents("documents", None, None)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["_key"], "kept");
    assert_eq!(rows[0].get("text"), None, "{rows:?}");
}

#[tokio::test]
async fn an_update_merges_into_the_stored_document() {
    let (state, _) = state(Duration::ZERO);
    state
        .backend
        .create_document("documents", json!({"_key": "old", "kept": true}))
        .await
        .unwrap();
    let mut request = request(vec![json!({"_key": "old", "text": "a"})]);
    request.update = true;
    let Json(response) = embed_documents(State(state.clone()), Json(request))
        .await
        .unwrap();
    assert_eq!(response["keys"], json!(["old"]));
    let old = state
        .backend
        .get_document("documents", "old")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((&old["kept"], &old["text"]), (&json!(true), &json!("a")));
}

#[tokio::test]
async fn an_update_without_a_key_or_with_upsert_is_refused_before_any_call() {
    let (state, started) = state(Duration::ZERO);
    for (item, upsert) in [
        (json!({"text": "a"}), false),
        (json!({"_key": 7, "text": "a"}), false),
        (json!({"_key": "", "text": "a"}), false),
        (json!({"_key": "k", "text": "a"}), true),
    ] {
        let mut request = request(vec![item.clone()]);
        request.update = true;
        request.upsert = upsert;
        let error = embed_documents(State(state.clone()), Json(request))
            .await
            .unwrap_err();
        assert!(
            matches!(error.0, CogniGraphError::ValidationError(_)),
            "{item} upsert {upsert}: {error:?}"
        );
    }
    assert_eq!(started.load(Ordering::SeqCst), 0);
}

#[path = "documents_embed_overlap_tests.rs"]
mod overlap;

#[path = "documents_embed_expected_tests.rs"]
mod expected;
