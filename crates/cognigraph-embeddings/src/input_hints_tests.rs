//! Query and document hints, as each provider sends them. Off by default, so
//! vectors stored before the setting existed keep matching. When on, a model
//! trained for asymmetric retrieval gets its own mechanism: text prefixes for
//! `gemini-embedding-2`, a task type for earlier Gemini models, a query
//! instruction for Qwen3 embeddings; other models get the text unchanged.
//! Every test reads the request body the provider sent to a local stub.

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::{EmbeddingProvider, InputKind};

/// Accept one request, answer it with `answer`, and hand back its JSON body.
async fn capture(answer: Value) -> (String, tokio::task::JoinHandle<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let mut length = 0;
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        let text = answer.to_string();
        reader
            .get_mut()
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    });
    (base, handle)
}

fn gemini(base: &str, model: &str, hints: bool) -> crate::gemini::GeminiProvider {
    crate::gemini::GeminiProvider::new(
        "synthetic-test-key".into(),
        Some(base.into()),
        Some(model.into()),
        None,
    )
    .unwrap()
    .with_input_hints(hints)
}

fn ollama(base: &str, model: &str, hints: bool) -> crate::ollama::OllamaProvider {
    crate::ollama::OllamaProvider::new(Some(base.into()), Some(model.into()))
        .unwrap()
        .with_input_hints(hints)
}

/// What a Gemini request sent for its one input: the text and the task type.
async fn gemini_sent(model: &str, hints: bool, kind: InputKind) -> (String, Option<String>) {
    let (base, body) = capture(json!({"embeddings": [{"values": [1.0, 0.0]}]})).await;
    gemini(&base, model, hints)
        .embed_as(&["dose"], kind)
        .await
        .unwrap();
    let body = body.await.unwrap();
    let request = &body["requests"][0];
    (
        request["content"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned(),
        request
            .get("taskType")
            .map(|task| task.as_str().unwrap().to_owned()),
    )
}

async fn ollama_sent(model: &str, hints: bool, kind: InputKind) -> String {
    let (base, body) = capture(json!({"embeddings": [[1.0, 0.0]]})).await;
    ollama(&base, model, hints)
        .embed_as(&["dose"], kind)
        .await
        .unwrap();
    body.await.unwrap()["input"][0].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn hints_are_off_by_default_and_change_nothing() {
    let (base, body) = capture(json!({"embeddings": [{"values": [1.0, 0.0]}]})).await;
    crate::gemini::GeminiProvider::new("synthetic-test-key".into(), Some(base), None, None)
        .unwrap()
        .embed_as(&["dose"], InputKind::Query)
        .await
        .unwrap();
    let body = body.await.unwrap();
    assert_eq!(body["requests"][0]["content"]["parts"][0]["text"], "dose");
    assert!(body["requests"][0].get("taskType").is_none(), "{body}");
    for kind in [InputKind::Query, InputKind::Document] {
        assert_eq!(
            gemini_sent("gemini-embedding-2", false, kind).await,
            ("dose".into(), None)
        );
        assert_eq!(ollama_sent("qwen3-embedding:8b", false, kind).await, "dose");
    }
}

#[tokio::test]
async fn gemini_embedding_2_takes_the_documented_text_prefixes() {
    assert_eq!(
        gemini_sent("gemini-embedding-2", true, InputKind::Query).await,
        ("task: search result | query: dose".into(), None)
    );
    assert_eq!(
        gemini_sent("gemini-embedding-2", true, InputKind::Document).await,
        ("title: none | text: dose".into(), None)
    );
}

#[tokio::test]
async fn earlier_gemini_models_take_a_task_type() {
    assert_eq!(
        gemini_sent("gemini-embedding-001", true, InputKind::Query).await,
        ("dose".into(), Some("RETRIEVAL_QUERY".into()))
    );
    assert_eq!(
        gemini_sent("gemini-embedding-001", true, InputKind::Document).await,
        ("dose".into(), Some("RETRIEVAL_DOCUMENT".into()))
    );
}

#[tokio::test]
async fn qwen3_embeddings_instruct_the_query_only() {
    assert_eq!(
        ollama_sent("qwen3-embedding:8b", true, InputKind::Query).await,
        "Instruct: Given a web search query, retrieve relevant passages that answer the query\nQuery:dose"
    );
    assert_eq!(
        ollama_sent("qwen3-embedding:8b", true, InputKind::Document).await,
        "dose"
    );
}

#[tokio::test]
async fn a_model_without_a_mechanism_gets_the_text_unchanged() {
    for kind in [InputKind::Query, InputKind::Document] {
        assert_eq!(ollama_sent("bge-m3", true, kind).await, "dose");
    }
    let (base, body) = capture(json!({"data": [{"index": 0, "embedding": [1.0, 0.0]}]})).await;
    crate::openai::OpenAiProvider::new("synthetic-test-key".into(), Some(base), None)
        .unwrap()
        .with_input_hints(true)
        .embed_as(&["dose"], InputKind::Query)
        .await
        .unwrap();
    assert_eq!(body.await.unwrap()["input"], json!(["dose"]));
}

#[tokio::test]
async fn plain_embed_never_marks_a_text() {
    let (base, body) = capture(json!({"embeddings": [{"values": [1.0, 0.0]}]})).await;
    gemini(&base, "gemini-embedding-2", true)
        .embed(&["dose"])
        .await
        .unwrap();
    assert_eq!(
        body.await.unwrap()["requests"][0]["content"]["parts"][0]["text"],
        "dose"
    );
}

/// An OpenAI-compatible server (vLLM, Text Embeddings Inference) can serve
/// Qwen3 embeddings under its Hugging Face name.
#[tokio::test]
async fn an_openai_compatible_qwen3_model_is_instructed_too() {
    for (kind, expected) in [
        (
            InputKind::Query,
            "Instruct: Given a web search query, retrieve relevant passages that answer the query\nQuery:dose",
        ),
        (InputKind::Document, "dose"),
    ] {
        let (base, body) = capture(json!({"data": [{"index": 0, "embedding": [1.0, 0.0]}]})).await;
        crate::openai::OpenAiProvider::new(
            String::new(),
            Some(base),
            Some("Qwen/Qwen3-Embedding-0.6B".into()),
        )
        .unwrap()
        .with_input_hints(true)
        .embed_as(&["dose"], kind)
        .await
        .unwrap();
        assert_eq!(body.await.unwrap()["input"], json!([expected]));
    }
}
