//! Provider failures are typed, so a server can tell them apart from its own
//! errors and keep the upstream text out of responses; an error body is read
//! only up to its limit, and the log keeps only an excerpt.

use anyhow::Context;
use serde_json::json;

use super::retry_tests::{Reply, quick, stub};
use crate::EmbeddingProvider;
use crate::completion::CompletionProvider;
use crate::provider_error::*;

const MARKER: &str = "UPSTREAM-SECRET-7f3a";

/// A non-JSON body of `size` bytes that starts and ends with a marker.
fn large_page(size: usize) -> String {
    let head = format!("<html>{MARKER}-head ");
    let tail = format!(" {MARKER}-tail</html>");
    let fill = "x".repeat(size - head.len() - tail.len());
    format!("{head}{fill}{tail}")
}

fn assert_capped(error: &anyhow::Error) {
    assert!(is_provider_failure(error), "{error:#}");
    let text = format!("{error:#}");
    assert!(text.contains(&format!("{MARKER}-head")), "{text}");
    assert!(!text.contains(&format!("{MARKER}-tail")), "{text}");
    assert!(text.len() < ERROR_BODY_LIMIT + 200, "{} bytes", text.len());
}

#[test]
fn wrap_marks_an_error_once_and_survives_context() {
    let plain = anyhow::anyhow!("plain failure");
    assert!(!is_provider_failure(&plain));
    let wrapped = ProviderError::wrap(plain);
    assert!(is_provider_failure(&wrapped));
    assert_eq!(format!("{wrapped:#}"), "plain failure");
    let with_context = Err::<(), _>(wrapped).context("judging").unwrap_err();
    assert!(is_provider_failure(&with_context));
    let again = ProviderError::wrap(with_context);
    assert_eq!(again.chain().count(), 2, "{again:#}");
    assert_eq!(format!("{again:#}"), "judging: plain failure");
}

#[test]
fn the_wrapped_text_keeps_every_cause() {
    let inner = Err::<(), _>(anyhow::anyhow!("401 from upstream"))
        .context("completion request")
        .unwrap_err();
    assert_eq!(
        ProviderError::wrap(inner).to_string(),
        "completion request: 401 from upstream"
    );
}

#[test]
fn the_log_excerpt_stops_at_the_limit_on_a_character_boundary() {
    assert_eq!(log_excerpt("short"), "short");
    let exact = "a".repeat(LOG_DETAIL_LIMIT);
    assert_eq!(log_excerpt(&exact), exact);
    let long = "b".repeat(LOG_DETAIL_LIMIT + 1);
    assert_eq!(log_excerpt(&long).len(), LOG_DETAIL_LIMIT);
    // A two-byte character straddling the limit is left out whole.
    let straddling = format!("{}é", "c".repeat(LOG_DETAIL_LIMIT - 1));
    assert_eq!(log_excerpt(&straddling), "c".repeat(LOG_DETAIL_LIMIT - 1));
    // The limit is one KiB.
    assert_eq!(log_excerpt(&"d".repeat(2000)).len(), 1024);
}

#[tokio::test]
async fn an_error_body_over_eight_kib_is_cut() {
    let (base, _) = stub(vec![Reply::body(500, large_page(10_000))]).await;
    let provider =
        crate::openai::OpenAiProvider::new("synthetic-test-key".into(), Some(base), None)
            .unwrap()
            .with_retry(quick());
    let text = format!("{:#}", provider.embed(&["a"]).await.unwrap_err());
    assert!(!text.contains(&format!("{MARKER}-tail")), "{text}");
    assert!(text.len() < 8 * 1024 + 200, "{} bytes", text.len());
}

#[tokio::test]
async fn openai_embedding_error_body_is_capped_and_typed() {
    let (base, _) = stub(vec![Reply::body(500, large_page(100_000))]).await;
    let provider =
        crate::openai::OpenAiProvider::new("synthetic-test-key".into(), Some(base), None)
            .unwrap()
            .with_retry(quick());
    assert_capped(&provider.embed(&["a"]).await.unwrap_err());
}

#[tokio::test]
async fn openai_embedding_401_is_a_provider_failure() {
    let (base, _) = stub(vec![Reply::json_status(
        401,
        json!({"error": {"message": format!("{MARKER} invalid key")}}),
    )])
    .await;
    let provider =
        crate::openai::OpenAiProvider::new("synthetic-test-key".into(), Some(base), None)
            .unwrap()
            .with_retry(quick());
    let error = provider.embed(&["a"]).await.unwrap_err();
    assert!(is_provider_failure(&error));
    assert!(format!("{error:#}").contains(MARKER));
}

#[tokio::test]
async fn a_json_error_from_ollama_gemini_or_oauth_is_a_provider_failure() {
    let keyed = || json!({"error": {"message": format!("{MARKER} invalid key")}});
    let (base, _) = stub(vec![Reply::json_status(
        401,
        json!({"error": format!("{MARKER} invalid key")}),
    )])
    .await;
    let ollama = crate::ollama::OllamaProvider::new(Some(base), None)
        .unwrap()
        .with_retry(quick());
    let (base, _) = stub(vec![Reply::json_status(401, keyed())]).await;
    let gemini =
        crate::gemini::GeminiProvider::new("synthetic-test-key".into(), Some(base), None, None)
            .unwrap()
            .with_retry(quick());
    let (base, _) = stub(vec![
        Reply::json(json!({"access_token": "synthetic-token", "expires_in": 3600})),
        Reply::json_status(401, keyed()),
    ])
    .await;
    for error in [
        ollama.embed(&["a"]).await.unwrap_err(),
        gemini.embed(&["a"]).await.unwrap_err(),
        oauth(base).embed(&["a"]).await.unwrap_err(),
    ] {
        assert!(is_provider_failure(&error), "{error:#}");
        let text = format!("{error:#}");
        assert!(text.contains(&format!("{MARKER} invalid key")), "{text}");
        assert!(
            !text.contains("{\""),
            "the parsed message, not the body: {text}"
        );
    }
}

#[tokio::test]
async fn ollama_error_body_is_capped_and_typed() {
    let (base, _) = stub(vec![Reply::body(500, large_page(100_000))]).await;
    let provider = crate::ollama::OllamaProvider::new(Some(base), None)
        .unwrap()
        .with_retry(quick());
    assert_capped(&provider.embed(&["a"]).await.unwrap_err());
}

#[tokio::test]
async fn gemini_error_body_is_capped_and_typed() {
    let (base, _) = stub(vec![Reply::body(500, large_page(100_000))]).await;
    let provider =
        crate::gemini::GeminiProvider::new("synthetic-test-key".into(), Some(base), None, None)
            .unwrap()
            .with_retry(quick());
    assert_capped(&provider.embed(&["a"]).await.unwrap_err());
}

fn oauth(base: String) -> crate::oauth::OAuthProvider {
    crate::oauth::OAuthProvider::new(
        format!("{base}/token"),
        "synthetic-client".into(),
        "synthetic-secret".into(),
        None,
        base,
        None,
        false,
    )
    .unwrap()
    .with_retry(quick())
}

#[tokio::test]
async fn oauth_token_error_body_is_capped_and_typed() {
    let (base, _) = stub(vec![Reply::body(401, large_page(100_000))]).await;
    assert_capped(&oauth(base).embed(&["a"]).await.unwrap_err());
}

#[tokio::test]
async fn oauth_embedding_error_body_is_capped_and_typed() {
    let (base, _) = stub(vec![
        Reply::json(json!({"access_token": "synthetic-token", "expires_in": 3600})),
        Reply::body(500, large_page(100_000)),
    ])
    .await;
    assert_capped(&oauth(base).embed(&["a"]).await.unwrap_err());
}

#[tokio::test]
async fn openai_completion_error_body_is_capped_and_typed() {
    let (base, _) = stub(vec![Reply::body(500, large_page(100_000))]).await;
    let provider =
        crate::completion::OpenAiCompletion::new("synthetic-test-key".into(), Some(base), None)
            .unwrap()
            .with_retry(quick());
    let error = provider
        .complete_json("system", "user", &json!({"type": "object"}))
        .await
        .unwrap_err();
    assert_capped(&error);
}

#[tokio::test]
async fn gemini_completion_error_body_is_capped_and_typed() {
    let (base, _) = stub(vec![Reply::body(500, large_page(100_000))]).await;
    let provider =
        crate::completion::GeminiCompletion::new("synthetic-test-key".into(), Some(base), None)
            .unwrap()
            .with_retry(quick());
    let error = provider
        .complete_json("system", "user", &json!({"type": "object"}))
        .await
        .unwrap_err();
    assert_capped(&error);
}

#[tokio::test]
async fn an_unusable_completion_answer_is_a_provider_failure() {
    let (base, _) = stub(vec![Reply::json(
        json!({"choices": [{"message": {"content": "not json"}}]}),
    )])
    .await;
    let provider =
        crate::completion::OpenAiCompletion::new("synthetic-test-key".into(), Some(base), None)
            .unwrap()
            .with_retry(quick());
    let error = provider
        .complete_json("system", "user", &json!({"type": "object"}))
        .await
        .unwrap_err();
    assert!(is_provider_failure(&error), "{error:#}");
}

#[tokio::test]
async fn a_short_error_body_is_read_whole() {
    let (base, _) = stub(vec![Reply::body(503, format!("{MARKER} short"))]).await;
    let provider = crate::ollama::OllamaProvider::new(Some(base), None)
        .unwrap()
        .with_retry(quick());
    let error = provider.embed(&["a"]).await.unwrap_err();
    assert!(
        format!("{error:#}").ends_with(&format!("{MARKER} short")),
        "{error:#}"
    );
}
