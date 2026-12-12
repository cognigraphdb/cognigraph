//! Ollama local embeddings provider.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{EmbeddingProvider, InputKind};

/// Ollama embeddings provider for local model inference.
pub struct OllamaProvider {
    client: reqwest::Client,
    base_url: String,
    model: String,
    retry: crate::RetryPolicy,
    timeout: std::time::Duration,
    dimension: crate::vectors::Dimension,
    input_hints: bool,
}

impl OllamaProvider {
    pub fn new(base_url: Option<String>, model: Option<String>) -> anyhow::Result<Self> {
        let timeout = crate::DEFAULT_REQUEST_TIMEOUT;
        let client = crate::http::client("Ollama", timeout)?;
        Ok(Self {
            client,
            // A trailing slash would make the request path `//api/embed`.
            base_url: base_url
                .map(|url| url.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "http://localhost:11434".to_string()),
            model: model.unwrap_or_else(|| "nomic-embed-text".to_string()),
            retry: crate::RetryPolicy::default(),
            timeout,
            dimension: crate::vectors::Dimension::new(None),
            input_hints: false,
        })
    }

    /// Stop each request after `timeout` (the default is
    /// [`crate::DEFAULT_REQUEST_TIMEOUT`]); every retry gets the whole limit.
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> anyhow::Result<Self> {
        self.client = crate::http::client("Ollama", timeout)?;
        self.timeout = timeout;
        Ok(self)
    }

    /// How long one request may take.
    pub fn request_timeout(&self) -> std::time::Duration {
        self.timeout
    }

    /// Mark queries and documents the way this model expects (see
    /// [`EmbeddingProvider::embed_as`]); off by default.
    pub fn with_input_hints(mut self, on: bool) -> Self {
        self.input_hints = on;
        self
    }

    /// Replace the retry policy (the default retries twice).
    pub fn with_retry(mut self, retry: crate::RetryPolicy) -> Self {
        self.retry = retry;
        self
    }
}

#[derive(Serialize)]
struct EmbedRequest<'a> {
    model: &'a str,
    input: &'a [&'a str],
}

#[derive(Deserialize)]
struct EmbedResponse {
    embeddings: Vec<Vec<f64>>,
}

#[derive(Deserialize)]
struct OllamaError {
    error: String,
}

#[async_trait::async_trait]
impl EmbeddingProvider for OllamaProvider {
    fn model_name(&self) -> &str {
        &self.model
    }

    fn query_identity(&self) -> String {
        let mark = crate::input_hints::instruction_query_mark(self.input_hints, &self.model);
        crate::input_hints::query_identity(&self.model, mark.as_deref())
    }

    fn dimension(&self) -> Option<usize> {
        self.dimension.get()
    }

    async fn embed_as(&self, texts: &[&str], kind: InputKind) -> Result<Vec<Vec<f64>>> {
        if self.input_hints && kind == InputKind::Query && crate::input_hints::is_qwen3(&self.model)
        {
            let texts = crate::input_hints::prefixed(crate::input_hints::QWEN3_QUERY, texts);
            let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
            return self.embed(&texts).await;
        }
        self.embed(texts).await
    }

    async fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f64>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }

        let url = format!("{}/api/embed", self.base_url);

        let request = EmbedRequest {
            model: &self.model,
            input: texts,
        };

        let response = self
            .retry
            .send(|| self.client.post(&url).json(&request))
            .await
            .map_err(|error| {
                crate::http::send_failure(
                    error,
                    "Ollama",
                    self.timeout,
                    "Failed to connect to Ollama. Is it running?",
                )
            })?;

        let status = response.status();
        if !status.is_success() {
            let body = crate::provider_error::error_body(response).await;
            if let Ok(err) = serde_json::from_str::<OllamaError>(&body) {
                return Err(crate::ProviderError::failure(format!(
                    "Ollama error ({}): {}",
                    status, err.error
                )));
            }
            return Err(crate::ProviderError::failure(format!(
                "Ollama error ({}): {}",
                status, body
            )));
        }
        let body = response
            .text()
            .await
            .context("Failed to read Ollama response body")?;

        let parsed: EmbedResponse =
            serde_json::from_str(&body).context("Failed to parse Ollama embeddings response")?;

        self.dimension
            .check("Ollama", parsed.embeddings, texts.len())
    }
}
