//! A local OpenAI-compatible server (Text Embeddings Inference, vLLM) often
//! runs without authentication: an empty key sends no `Authorization` header.

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::EmbeddingProvider;

/// Accept one request and hand back its header lines, lower-cased.
async fn headers() -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut lines = Vec::new();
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
            lines.push(line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        let answer = r#"{"data":[{"index":0,"embedding":[0.5,0.25]}]}"#;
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
        lines
    });
    (base, handle)
}

#[tokio::test]
async fn an_empty_key_sends_no_authorization_header() {
    let (base, lines) = headers().await;
    crate::openai::OpenAiProvider::new(String::new(), Some(base), Some("granite".into()))
        .unwrap()
        .embed(&["hello"])
        .await
        .unwrap();
    let lines = lines.await.unwrap();
    assert!(lines[0].starts_with("post /v1/embeddings "), "{lines:?}");
    assert!(
        !lines.iter().any(|line| line.starts_with("authorization:")),
        "{lines:?}"
    );
}

#[tokio::test]
async fn a_key_is_sent_as_a_bearer_token() {
    let (base, lines) = headers().await;
    crate::openai::OpenAiProvider::new("embedding-key".into(), Some(base), None)
        .unwrap()
        .embed(&["hello"])
        .await
        .unwrap();
    assert!(
        lines
            .await
            .unwrap()
            .contains(&"authorization: bearer embedding-key".to_owned())
    );
}
