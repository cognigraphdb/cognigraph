//! The request timeout of an embedding provider is configurable, and a
//! request that runs out of time is reported as a timeout, not as a refused
//! connection. Every test talks to a local stub over real HTTP.

use std::time::{Duration, Instant};

use serde_json::json;

use super::retry_tests::{Reply, stub};
use crate::{DEFAULT_REQUEST_TIMEOUT, EmbeddingProvider, RetryPolicy};

/// Long enough for a request to reach the stub also on a machine that stalls.
const SHORT: Duration = Duration::from_millis(1_500);
/// Nobody waits for it.
const SLOW: Duration = Duration::from_secs(60);

fn once() -> RetryPolicy {
    RetryPolicy {
        attempts: 1,
        ..RetryPolicy::default()
    }
}

fn ollama_ok() -> Reply {
    Reply::json(json!({"embeddings": [[0.5, 0.5]]}))
}

fn ollama(base: String, timeout: Duration) -> crate::ollama::OllamaProvider {
    crate::ollama::OllamaProvider::new(Some(base), None)
        .unwrap()
        .with_timeout(timeout)
        .unwrap()
        .with_retry(once())
}

/// A base URL nothing listens on: the port was bound, then released.
async fn closed_port() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    base
}

#[test]
fn the_default_request_timeout_is_two_minutes() {
    assert_eq!(DEFAULT_REQUEST_TIMEOUT, Duration::from_secs(120));
    let provider = crate::ollama::OllamaProvider::new(None, None).unwrap();
    assert_eq!(provider.request_timeout(), DEFAULT_REQUEST_TIMEOUT);
}

#[tokio::test]
async fn an_ollama_request_stops_at_the_configured_timeout_and_says_so() {
    let (base, count) = stub(vec![ollama_ok().delayed(SLOW)]).await;
    let provider = ollama(base, SHORT);
    assert_eq!(provider.request_timeout(), SHORT);
    let started = Instant::now();
    let error = provider.embed(&["a"]).await.unwrap_err();
    let elapsed = started.elapsed();
    let text = format!("{error:#}");
    assert!(elapsed >= SHORT, "{elapsed:?}");
    assert!(elapsed < SLOW, "it waited for the slow answer: {elapsed:?}");
    assert!(
        text.starts_with("Ollama embeddings request timed out after 1.5s"),
        "{text}"
    );
    assert!(!text.contains("Is it running"), "{text}");
    assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_ollama_answer_inside_the_timeout_is_used() {
    let (base, _) = stub(vec![ollama_ok().delayed(Duration::from_millis(50))]).await;
    let provider = ollama(base, Duration::from_secs(2));
    assert_eq!(provider.embed(&["a"]).await.unwrap(), vec![vec![0.5, 0.5]]);
}

#[tokio::test]
async fn a_refused_ollama_connection_still_asks_whether_it_runs() {
    let provider = ollama(closed_port().await, SHORT);
    let text = format!("{:#}", provider.embed(&["a"]).await.unwrap_err());
    assert!(
        text.starts_with("Failed to connect to Ollama. Is it running?"),
        "{text}"
    );
    assert!(!text.contains("timed out after"), "{text}");
}

#[tokio::test]
async fn an_openai_request_stops_at_the_configured_timeout_and_says_so() {
    let (base, _) = stub(vec![
        Reply::json(json!({"data": [{"embedding": [0.5]}]})).delayed(SLOW),
    ])
    .await;
    let provider =
        crate::openai::OpenAiProvider::new("synthetic-test-key".into(), Some(base), None)
            .unwrap()
            .with_timeout(SHORT)
            .unwrap()
            .with_retry(once());
    assert_eq!(provider.request_timeout(), SHORT);
    let started = Instant::now();
    let text = format!("{:#}", provider.embed(&["a"]).await.unwrap_err());
    assert!(started.elapsed() < SLOW, "{:?}", started.elapsed());
    assert!(
        text.starts_with("OpenAI embeddings request timed out after 1.5s"),
        "{text}"
    );
}

#[tokio::test]
async fn a_gemini_request_stops_at_the_configured_timeout_and_says_so() {
    let (base, _) = stub(vec![
        Reply::json(json!({"embeddings": [{"values": [0.5]}]})).delayed(SLOW),
    ])
    .await;
    let provider =
        crate::gemini::GeminiProvider::new("synthetic-test-key".into(), Some(base), None, None)
            .unwrap()
            .with_timeout(SHORT)
            .unwrap()
            .with_retry(once());
    assert_eq!(provider.request_timeout(), SHORT);
    let started = Instant::now();
    let text = format!("{:#}", provider.embed(&["a"]).await.unwrap_err());
    assert!(started.elapsed() < SLOW, "{:?}", started.elapsed());
    assert!(
        text.starts_with("Gemini embeddings request timed out after 1.5s"),
        "{text}"
    );
}

#[tokio::test]
async fn every_attempt_gets_the_whole_timeout_and_the_last_one_is_reported() {
    let (base, count) = stub(vec![ollama_ok().delayed(SLOW)]).await;
    let provider = crate::ollama::OllamaProvider::new(Some(base), None)
        .unwrap()
        .with_timeout(SHORT)
        .unwrap()
        .with_retry(RetryPolicy {
            attempts: 2,
            base_delay: Duration::from_millis(5),
            max_delay: Duration::from_millis(5),
            max_retry_after: Duration::from_secs(1),
        });
    let text = format!("{:#}", provider.embed(&["a"]).await.unwrap_err());
    assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(text.contains("timed out after 1.5s"), "{text}");
}
