//! Ollama local embeddings provider.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::EmbeddingProvider;

/// Ollama embeddings provider for local model inference.
pub struct OllamaProvider {
    client: reqwest::Client,
    base_url: String,
    model: String,
    retry: crate::RetryPolicy,
}

impl OllamaProvider {
    pub fn new(base_url: Option<String>, model: Option<String>) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(30))
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .context("Failed to build HTTP client for Ollama provider")?;
        Ok(Self {
            client,
            base_url: base_url.unwrap_or_else(|| "http://localhost:11434".to_string()),
            model: model.unwrap_or_else(|| "nomic-embed-text".to_string()),
            retry: crate::RetryPolicy::default(),
        })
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
            .context("Failed to connect to Ollama. Is it running?")?;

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

        if parsed.embeddings.len() != texts.len() {
            bail!(
                "Ollama returned {} embeddings for {} inputs",
                parsed.embeddings.len(),
                texts.len()
            );
        }

        Ok(parsed.embeddings)
    }
}
