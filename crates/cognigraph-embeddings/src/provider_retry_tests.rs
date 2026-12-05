//! Every provider that calls out over HTTP goes through the retry policy:
//! one 503 followed by a good answer is a success after two requests.

use std::sync::atomic::Ordering;

use serde_json::json;

use super::retry_tests::{Reply, quick, stub};
use crate::EmbeddingProvider;
use crate::completion::CompletionProvider;

#[tokio::test]
async fn ollama_retries() {
    let (base, count) = stub(vec![
        Reply::status(503),
        Reply::json(json!({"embeddings": [[1.0, 0.0]]})),
    ])
    .await;
    let provider = crate::ollama::OllamaProvider::new(Some(base), None)
        .unwrap()
        .with_retry(quick());
    assert_eq!(provider.embed(&["a"]).await.unwrap(), vec![vec![1.0, 0.0]]);
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn gemini_retries() {
    let (base, count) = stub(vec![
        Reply::status(503),
        Reply::json(json!({"embeddings": [{"values": [1.0, 0.0]}]})),
    ])
    .await;
    let provider =
        crate::gemini::GeminiProvider::new("synthetic-test-key".into(), Some(base), None, None)
            .unwrap()
            .with_retry(quick());
    assert_eq!(provider.embed(&["a"]).await.unwrap(), vec![vec![1.0, 0.0]]);
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn oauth_retries_the_token_and_the_embedding_call() {
    let (base, count) = stub(vec![
        Reply::status(503),
        Reply::json(json!({"access_token": "synthetic-token", "expires_in": 3600})),
        Reply::status(502),
        Reply::json(json!({"data": [{"embedding": [1.0, 0.0]}]})),
    ])
    .await;
    let provider = crate::oauth::OAuthProvider::new(
        format!("{base}/token"),
        "synthetic-client".into(),
        "synthetic-secret".into(),
        None,
        base,
        None,
        false,
    )
    .unwrap()
    .with_retry(quick());
    assert_eq!(provider.embed(&["a"]).await.unwrap(), vec![vec![1.0, 0.0]]);
    assert_eq!(count.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn openai_completion_retries() {
    let (base, count) = stub(vec![
        Reply::status(429).retry_after("0"),
        Reply::json(json!({"choices": [{"message": {"content": "{\"answer\":\"ok\"}"}}]})),
    ])
    .await;
    let provider = crate::completion::OpenAiCompletion::new(
        "synthetic-test-key".into(),
        Some(base),
        Some("custom-model".into()),
    )
    .unwrap()
    .with_retry(quick());
    let answer = provider
        .complete_json("system", "user", &json!({"type": "object"}))
        .await
        .unwrap();
    assert_eq!(answer, json!({"answer": "ok"}));
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn gemini_completion_retries() {
    let (base, count) = stub(vec![
        Reply::status(500),
        Reply::json(
            json!({"candidates": [{"content": {"parts": [{"text": "{\"answer\":\"ok\"}"}]}}]}),
        ),
    ])
    .await;
    let provider =
        crate::completion::GeminiCompletion::new("synthetic-test-key".into(), Some(base), None)
            .unwrap()
            .with_retry(quick());
    let answer = provider
        .complete_json("system", "user", &json!({"type": "object"}))
        .await
        .unwrap();
    assert_eq!(answer, json!({"answer": "ok"}));
    assert_eq!(count.load(Ordering::SeqCst), 2);
}
