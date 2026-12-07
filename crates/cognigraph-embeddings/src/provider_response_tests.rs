//! What a provider's successful answer must hold before its vectors are used:
//! one vector per input, placed by the answer's `index` where it has one,
//! none empty, all of one length, and that length the provider's dimension
//! (the configured one, else the one its first good answer showed). Anything
//! else is a provider failure, never a vector stored on the wrong document.
//! Every test talks to a local stub over real HTTP.

use serde_json::{Value, json};

use super::retry_tests::{Reply, quick, stub};
use crate::{EmbeddingProvider, is_provider_failure};

fn openai(base: &str) -> crate::openai::OpenAiProvider {
    crate::openai::OpenAiProvider::new("synthetic-test-key".into(), Some(base.into()), None)
        .unwrap()
        .with_retry(quick())
}

fn ollama(base: &str) -> crate::ollama::OllamaProvider {
    crate::ollama::OllamaProvider::new(Some(base.into()), None)
        .unwrap()
        .with_retry(quick())
}

fn gemini(base: &str, dimension: Option<usize>) -> crate::gemini::GeminiProvider {
    crate::gemini::GeminiProvider::new(
        "synthetic-test-key".into(),
        Some(base.into()),
        None,
        dimension,
    )
    .unwrap()
    .with_retry(quick())
}

fn oauth(base: &str) -> crate::oauth::OAuthProvider {
    crate::oauth::OAuthProvider::new(
        format!("{base}/token"),
        "synthetic-client".into(),
        "synthetic-secret".into(),
        None,
        base.into(),
        None,
        false,
    )
    .unwrap()
    .with_retry(quick())
}

fn token() -> Reply {
    Reply::json(json!({"access_token": "synthetic-token", "expires_in": 3600}))
}

/// An OpenAI-shaped answer: `(index, vector)` pairs, `None` leaving the
/// index out.
fn openai_answer(items: &[(Option<usize>, Value)]) -> Reply {
    let data: Vec<Value> = items
        .iter()
        .map(|(index, embedding)| match index {
            Some(index) => json!({"index": index, "embedding": embedding}),
            None => json!({"embedding": embedding}),
        })
        .collect();
    Reply::json(json!({"data": data}))
}

fn ollama_answer(vectors: Value) -> Reply {
    Reply::json(json!({"embeddings": vectors}))
}

fn gemini_answer(vectors: &[Value]) -> Reply {
    let embeddings: Vec<Value> = vectors
        .iter()
        .map(|values| json!({"values": values}))
        .collect();
    Reply::json(json!({"embeddings": embeddings}))
}

fn refused(result: anyhow::Result<Vec<Vec<f64>>>, expected: &str) {
    let error = result.expect_err("the answer must be refused");
    assert!(is_provider_failure(&error), "{error:#}");
    let text = format!("{error:#}");
    assert!(text.contains(expected), "expected {expected:?} in {text}");
}

// OpenAI-compatible answers carry an index.

#[tokio::test]
async fn openai_places_vectors_by_index() {
    let (base, _) = stub(vec![openai_answer(&[
        (Some(2), json!([0.0, 3.0])),
        (Some(0), json!([1.0, 0.0])),
        (Some(1), json!([0.0, 2.0])),
    ])])
    .await;
    let vectors = openai(&base).embed(&["a", "b", "c"]).await.unwrap();
    assert_eq!(
        vectors,
        vec![vec![1.0, 0.0], vec![0.0, 2.0], vec![0.0, 3.0]]
    );
}

#[tokio::test]
async fn openai_without_indexes_keeps_the_answer_order() {
    let (base, _) = stub(vec![openai_answer(&[
        (None, json!([1.0, 0.0])),
        (None, json!([0.0, 2.0])),
    ])])
    .await;
    let vectors = openai(&base).embed(&["a", "b"]).await.unwrap();
    assert_eq!(vectors, vec![vec![1.0, 0.0], vec![0.0, 2.0]]);
}

#[tokio::test]
async fn openai_refuses_a_duplicate_index() {
    let (base, _) = stub(vec![openai_answer(&[
        (Some(0), json!([1.0, 0.0])),
        (Some(0), json!([0.0, 2.0])),
    ])])
    .await;
    refused(
        openai(&base).embed(&["a", "b"]).await,
        "index 0 more than once",
    );
}

#[tokio::test]
async fn openai_refuses_an_index_out_of_range() {
    let (base, _) = stub(vec![openai_answer(&[
        (Some(0), json!([1.0, 0.0])),
        (Some(2), json!([0.0, 2.0])),
    ])])
    .await;
    refused(
        openai(&base).embed(&["a", "b"]).await,
        "index 2 for 2 inputs",
    );
}

#[tokio::test]
async fn openai_refuses_indexes_on_only_some_vectors() {
    let (base, _) = stub(vec![openai_answer(&[
        (Some(1), json!([1.0, 0.0])),
        (None, json!([0.0, 2.0])),
    ])])
    .await;
    refused(
        openai(&base).embed(&["a", "b"]).await,
        "with an index and some without",
    );
}

#[tokio::test]
async fn openai_refuses_a_short_answer() {
    let (base, _) = stub(vec![openai_answer(&[(Some(0), json!([1.0, 0.0]))])]).await;
    refused(
        openai(&base).embed(&["a", "b"]).await,
        "1 embeddings for 2 inputs",
    );
}

#[tokio::test]
async fn openai_refuses_an_empty_vector() {
    let (base, _) = stub(vec![openai_answer(&[
        (Some(0), json!([1.0, 0.0])),
        (Some(1), json!([])),
    ])])
    .await;
    refused(
        openai(&base).embed(&["a", "b"]).await,
        "empty embedding for input 1",
    );
}

#[tokio::test]
async fn openai_refuses_vectors_of_different_lengths() {
    let (base, _) = stub(vec![openai_answer(&[
        (Some(0), json!([1.0, 0.0])),
        (Some(1), json!([0.0, 2.0, 3.0])),
    ])])
    .await;
    refused(
        openai(&base).embed(&["a", "b"]).await,
        "different lengths (2 and 3)",
    );
}

#[tokio::test]
async fn openai_refuses_a_dimension_that_changes_between_calls() {
    let (base, _) = stub(vec![
        openai_answer(&[(Some(0), json!([1.0, 0.0]))]),
        openai_answer(&[(Some(0), json!([1.0, 0.0, 0.0]))]),
    ])
    .await;
    let provider = openai(&base);
    assert_eq!(provider.dimension(), None);
    provider.embed(&["a"]).await.unwrap();
    assert_eq!(provider.dimension(), Some(2));
    refused(provider.embed(&["b"]).await, "3-dimensional");
    assert_eq!(provider.dimension(), Some(2));
}

#[tokio::test]
async fn oauth_places_vectors_by_index_and_refuses_a_duplicate() {
    let (base, _) = stub(vec![
        token(),
        openai_answer(&[(Some(1), json!([0.0, 2.0])), (Some(0), json!([1.0, 0.0]))]),
    ])
    .await;
    let vectors = oauth(&base).embed(&["a", "b"]).await.unwrap();
    assert_eq!(vectors, vec![vec![1.0, 0.0], vec![0.0, 2.0]]);

    let (base, _) = stub(vec![
        token(),
        openai_answer(&[(Some(1), json!([0.0, 2.0])), (Some(1), json!([1.0, 0.0]))]),
    ])
    .await;
    refused(
        oauth(&base).embed(&["a", "b"]).await,
        "index 1 more than once",
    );
}

#[tokio::test]
async fn oauth_refuses_an_empty_vector_and_a_short_answer() {
    let (base, _) = stub(vec![token(), openai_answer(&[(Some(0), json!([]))])]).await;
    refused(
        oauth(&base).embed(&["a"]).await,
        "empty embedding for input 0",
    );
    let (base, _) = stub(vec![token(), openai_answer(&[])]).await;
    refused(
        oauth(&base).embed(&["a"]).await,
        "0 embeddings for 1 inputs",
    );
}

// Ollama and Gemini answer in input order, without an index.

#[tokio::test]
async fn ollama_refuses_short_empty_and_uneven_answers() {
    let (base, _) = stub(vec![ollama_answer(json!([[1.0, 0.0]]))]).await;
    refused(
        ollama(&base).embed(&["a", "b"]).await,
        "1 embeddings for 2 inputs",
    );
    let (base, _) = stub(vec![ollama_answer(json!([[1.0, 0.0], []]))]).await;
    refused(
        ollama(&base).embed(&["a", "b"]).await,
        "empty embedding for input 1",
    );
    let (base, _) = stub(vec![ollama_answer(json!([[1.0, 0.0], [1.0]]))]).await;
    refused(
        ollama(&base).embed(&["a", "b"]).await,
        "different lengths (2 and 1)",
    );
}

#[tokio::test]
async fn ollama_refuses_a_dimension_that_changes_between_calls() {
    let (base, _) = stub(vec![
        ollama_answer(json!([[1.0, 0.0]])),
        ollama_answer(json!([[1.0]])),
    ])
    .await;
    let provider = ollama(&base);
    assert_eq!(provider.embed(&["a"]).await.unwrap(), vec![vec![1.0, 0.0]]);
    refused(provider.embed(&["b"]).await, "1-dimensional");
}

#[tokio::test]
async fn gemini_refuses_short_empty_and_uneven_answers() {
    let (base, _) = stub(vec![gemini_answer(&[json!([1.0, 0.0])])]).await;
    refused(
        gemini(&base, None).embed(&["a", "b"]).await,
        "1 embeddings for 2 inputs",
    );
    let (base, _) = stub(vec![gemini_answer(&[json!([]), json!([1.0, 0.0])])]).await;
    refused(
        gemini(&base, None).embed(&["a", "b"]).await,
        "empty embedding for input 0",
    );
    let (base, _) = stub(vec![gemini_answer(&[json!([1.0, 0.0]), json!([1.0])])]).await;
    refused(
        gemini(&base, None).embed(&["a", "b"]).await,
        "different lengths (2 and 1)",
    );
}

#[tokio::test]
async fn gemini_refuses_a_dimension_other_than_the_configured_one() {
    let (base, _) = stub(vec![gemini_answer(&[json!([1.0, 0.0])])]).await;
    refused(gemini(&base, Some(3)).embed(&["a"]).await, "2-dimensional");
    let (base, _) = stub(vec![gemini_answer(&[json!([1.0, 0.0, 0.0])])]).await;
    let provider = gemini(&base, Some(3));
    assert_eq!(
        provider.embed(&["a"]).await.unwrap(),
        vec![vec![1.0, 0.0, 0.0]]
    );
    assert_eq!(provider.dimension(), Some(3));
}

#[tokio::test]
async fn a_refused_answer_does_not_set_the_dimension() {
    let (base, _) = stub(vec![
        ollama_answer(json!([[1.0, 0.0], [1.0]])),
        ollama_answer(json!([[1.0, 0.0, 0.0]])),
    ])
    .await;
    let provider = ollama(&base);
    assert!(provider.embed(&["a", "b"]).await.is_err());
    assert_eq!(provider.dimension(), None);
    assert_eq!(
        provider.embed(&["c"]).await.unwrap(),
        vec![vec![1.0, 0.0, 0.0]]
    );
    assert_eq!(provider.dimension(), Some(3));
}
