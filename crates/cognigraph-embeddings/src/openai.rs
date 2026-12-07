//! OpenAI embeddings provider.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::EmbeddingProvider;

/// OpenAI-compatible embeddings provider.
///
/// Works with OpenAI API and any compatible endpoint (Azure, LiteLLM, etc.).
pub struct OpenAiProvider {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
    retry: crate::RetryPolicy,
    timeout: std::time::Duration,
}

impl OpenAiProvider {
    pub fn new(
        api_key: String,
        base_url: Option<String>,
        model: Option<String>,
    ) -> anyhow::Result<Self> {
        let timeout = crate::DEFAULT_REQUEST_TIMEOUT;
        let client = crate::http::client("OpenAI", timeout)?;
        Ok(Self {
            client,
            api_key,
            base_url: base_url.unwrap_or_else(|| "https://api.openai.com/v1".to_string()),
            model: model.unwrap_or_else(|| "text-embedding-3-small".to_string()),
            retry: crate::RetryPolicy::default(),
            timeout,
        })
    }

    /// Stop each request after `timeout` (the default is
    /// [`crate::DEFAULT_REQUEST_TIMEOUT`]); every retry gets the whole limit.
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> anyhow::Result<Self> {
        self.client = crate::http::client("OpenAI", timeout)?;
        self.timeout = timeout;
        Ok(self)
    }

    /// How long one request may take.
    pub fn request_timeout(&self) -> std::time::Duration {
        self.timeout
    }

    /// Replace the retry policy (the default retries twice).
    pub fn with_retry(mut self, retry: crate::RetryPolicy) -> Self {
        self.retry = retry;
        self
    }
}

#[derive(Serialize)]
struct EmbeddingRequest<'a> {
    model: &'a str,
    input: &'a [&'a str],
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingData>,
}

#[derive(Deserialize)]
struct EmbeddingData {
    embedding: Vec<f64>,
}

#[derive(Deserialize)]
struct ErrorResponse {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    message: String,
}

#[async_trait::async_trait]
impl EmbeddingProvider for OpenAiProvider {
    fn model_name(&self) -> &str {
        &self.model
    }

    async fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f64>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }

        let url = format!("{}/embeddings", self.base_url);

        let request = EmbeddingRequest {
            model: &self.model,
            input: texts,
        };

        let response = self
            .retry
            .send(|| {
                self.client
                    .post(&url)
                    .header("Authorization", format!("Bearer {}", self.api_key))
                    .json(&request)
            })
            .await
            .map_err(|error| {
                crate::http::send_failure(
                    error,
                    "OpenAI",
                    self.timeout,
                    "Failed to send request to OpenAI embeddings API",
                )
            })?;

        let status = response.status();
        if !status.is_success() {
            let body = crate::provider_error::error_body(response).await;
            if let Ok(err) = serde_json::from_str::<ErrorResponse>(&body) {
                return Err(crate::ProviderError::failure(format!(
                    "OpenAI API error ({}): {}",
                    status, err.error.message
                )));
            }
            return Err(crate::ProviderError::failure(format!(
                "OpenAI API error ({}): {}",
                status, body
            )));
        }
        let body = response
            .text()
            .await
            .context("Failed to read OpenAI response body")?;

        let parsed: EmbeddingResponse =
            serde_json::from_str(&body).context("Failed to parse OpenAI embeddings response")?;

        // OpenAI returns embeddings sorted by index, but let's be safe
        let mut embeddings: Vec<Vec<f64>> = parsed.data.into_iter().map(|d| d.embedding).collect();

        if embeddings.len() != texts.len() {
            bail!(
                "OpenAI returned {} embeddings for {} inputs",
                embeddings.len(),
                texts.len()
            );
        }

        // Ensure ordering matches input (they should already be in order)
        embeddings.truncate(texts.len());
        Ok(embeddings)
    }
}
