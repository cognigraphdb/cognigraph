//! A base URL given with a trailing slash reaches the same endpoint as one
//! without: the provider must not request `//embeddings`.

use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::EmbeddingProvider;

/// A local server that records each request target and answers `body`.
async fn recording(body: serde_json::Value) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let targets = Arc::new(Mutex::new(Vec::new()));
    let seen = targets.clone();
    let body = body.to_string();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = seen.clone();
            let body = body.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let mut length = 0;
                let mut first = true;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if first {
                        let target = line.split_whitespace().nth(1).unwrap_or("").to_string();
                        seen.lock().unwrap().push(target);
                        first = false;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut request = vec![0; length];
                let _ = reader.read_exact(&mut request).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let stream = reader.get_mut();
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(body.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (base, targets)
}

#[tokio::test]
async fn openai_with_a_trailing_slash_requests_one_embeddings_path() {
    let (base, targets) = recording(json!({"data": [{"index": 0, "embedding": [1.0, 0.5]}]})).await;
    let provider = crate::openai::OpenAiProvider::new(
        "synthetic-key".into(),
        Some(format!("{base}/v1/")),
        None,
    )
    .unwrap();
    provider.embed(&["one"]).await.unwrap();
    assert_eq!(*targets.lock().unwrap(), ["/v1/embeddings"]);
}

#[tokio::test]
async fn ollama_with_a_trailing_slash_requests_one_embed_path() {
    let (base, targets) = recording(json!({"embeddings": [[1.0, 0.5]]})).await;
    let provider = crate::ollama::OllamaProvider::new(Some(format!("{base}/")), None).unwrap();
    provider.embed(&["one"]).await.unwrap();
    assert_eq!(*targets.lock().unwrap(), ["/api/embed"]);
}

#[tokio::test]
async fn a_base_url_without_a_trailing_slash_is_unchanged() {
    let (base, targets) = recording(json!({"data": [{"index": 0, "embedding": [1.0, 0.5]}]})).await;
    let provider = crate::openai::OpenAiProvider::new(
        "synthetic-key".into(),
        Some(format!("{base}/v1")),
        None,
    )
    .unwrap();
    provider.embed(&["one"]).await.unwrap();
    assert_eq!(*targets.lock().unwrap(), ["/v1/embeddings"]);
}
