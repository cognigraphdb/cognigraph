//! A configured embedding size is sent to the provider on every request, query
//! or document, and an answer of any other length is refused, so a model that
//! ignores the request never stores vectors of its default size.

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::{EmbeddingProvider, InputKind};

/// Accept one request, answer it with `answer`, and hand back the request
/// path and JSON body.
async fn capture(answer: String) -> (String, tokio::task::JoinHandle<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).await.unwrap();
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            let line = line.trim_end().to_ascii_lowercase();
            if let Some(value) = line.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        reader
            .get_mut()
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let path = request_line
            .split(' ')
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        (path, serde_json::from_slice(&body).unwrap())
    });
    (base, handle)
}

fn openai_answer(length: usize) -> String {
    serde_json::json!({"data": [{"index": 0, "embedding": vec![0.5; length]}]}).to_string()
}

fn gemini_answer(length: usize) -> String {
    serde_json::json!({"embeddings": [{"values": vec![0.5; length]}]}).to_string()
}

fn openai(base: String, model: &str, dimensions: Option<usize>) -> crate::openai::OpenAiProvider {
    crate::openai::OpenAiProvider::new(String::new(), Some(base), Some(model.into()))
        .unwrap()
        .with_dimensions(dimensions)
}

#[tokio::test]
async fn openai_sends_the_configured_size_and_accepts_vectors_of_it() {
    let (base, request) = capture(openai_answer(3)).await;
    let provider = openai(base, "text-embedding-3-large", Some(3));
    assert_eq!(provider.dimension(), Some(3));
    let vectors = provider.embed(&["hello"]).await.unwrap();
    assert_eq!(vectors, vec![vec![0.5; 3]]);
    let (path, body) = request.await.unwrap();
    assert_eq!(path, "/v1/embeddings");
    assert_eq!(body["dimensions"], 3, "{body}");
    assert_eq!(body["model"], "text-embedding-3-large");
}

#[tokio::test]
async fn openai_without_a_size_sends_no_dimensions_field() {
    let (base, request) = capture(openai_answer(2)).await;
    let provider = openai(base, "text-embedding-3-large", None);
    assert_eq!(provider.dimension(), None);
    provider.embed(&["hello"]).await.unwrap();
    let (_, body) = request.await.unwrap();
    assert!(body.get("dimensions").is_none(), "{body}");
}

#[tokio::test]
async fn openai_refuses_an_answer_of_another_size() {
    let (base, request) = capture(openai_answer(4)).await;
    let error = openai(base, "text-embedding-3-large", Some(3))
        .embed(&["hello"])
        .await
        .unwrap_err();
    request.await.unwrap();
    let message = format!("{error:#}");
    assert!(
        message.contains("4-dimensional") && message.contains("3-dimensional"),
        "{message}"
    );
}

#[tokio::test]
async fn openai_sends_the_size_on_hinted_queries_too() {
    let (base, request) = capture(openai_answer(2)).await;
    openai(base, "Qwen/Qwen3-Embedding-8B", Some(2))
        .with_input_hints(true)
        .embed_as(&["which phone"], InputKind::Query)
        .await
        .unwrap();
    let (_, body) = request.await.unwrap();
    assert_eq!(body["dimensions"], 2, "{body}");
    let input = body["input"][0].as_str().unwrap();
    assert!(
        input.starts_with("Instruct:") && input.ends_with("which phone"),
        "{input}"
    );
}

#[tokio::test]
async fn openai_sends_the_size_on_documents() {
    let (base, request) = capture(openai_answer(2)).await;
    openai(base, "text-embedding-v4", Some(2))
        .embed_as(&["a passage"], InputKind::Document)
        .await
        .unwrap();
    let (_, body) = request.await.unwrap();
    assert_eq!(body["dimensions"], 2, "{body}");
}

#[tokio::test]
async fn gemini_sends_the_size_as_output_dimensionality_and_refuses_another() {
    let (base, request) = capture(gemini_answer(2)).await;
    let provider = crate::gemini::GeminiProvider::new(
        "gemini-key".into(),
        Some(base),
        Some("gemini-embedding-2".into()),
        Some(2),
    )
    .unwrap();
    assert_eq!(provider.dimension(), Some(2));
    provider.embed(&["hello"]).await.unwrap();
    let (path, body) = request.await.unwrap();
    assert_eq!(path, "/v1/models/gemini-embedding-2:batchEmbedContents");
    assert_eq!(body["requests"][0]["outputDimensionality"], 2, "{body}");

    let (base, request) = capture(gemini_answer(5)).await;
    let error = crate::gemini::GeminiProvider::new(
        "gemini-key".into(),
        Some(base),
        Some("gemini-embedding-2".into()),
        Some(2),
    )
    .unwrap()
    .embed(&["hello"])
    .await
    .unwrap_err();
    request.await.unwrap();
    assert!(format!("{error:#}").contains("5-dimensional"), "{error:#}");
}
