//! Google Gemini embeddings provider.
//!
//! Uses the Generative Language API `batchEmbedContents` endpoint with the
//! `gemini-embedding-2` model by default. Docs:
//! https://ai.google.dev/gemini-api/docs/models/gemini-embedding-2

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::EmbeddingProvider;

pub struct GeminiProvider {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
    /// Optional embedding size (Gemini supports Matryoshka truncation).
    output_dimensionality: Option<usize>,
    retry: crate::RetryPolicy,
    timeout: std::time::Duration,
}

impl GeminiProvider {
    pub fn new(
        api_key: String,
        base_url: Option<String>,
        model: Option<String>,
        output_dimensionality: Option<usize>,
    ) -> Result<Self> {
        let timeout = crate::DEFAULT_REQUEST_TIMEOUT;
        let client = crate::http::client("Gemini", timeout)?;
        Ok(Self {
            client,
            api_key,
            base_url: base_url
                .unwrap_or_else(|| "https://generativelanguage.googleapis.com/v1beta".to_string()),
            model: model.unwrap_or_else(|| "gemini-embedding-2".to_string()),
            output_dimensionality,
            retry: crate::RetryPolicy::default(),
            timeout,
        })
    }

    /// Stop each request after `timeout` (the default is
    /// [`crate::DEFAULT_REQUEST_TIMEOUT`]); every retry gets the whole limit.
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> anyhow::Result<Self> {
        self.client = crate::http::client("Gemini", timeout)?;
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
#[serde(rename_all = "camelCase")]
struct BatchRequest<'a> {
    requests: Vec<EmbedRequest<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmbedRequest<'a> {
    model: String,
    content: Content<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_dimensionality: Option<usize>,
}

#[derive(Serialize)]
struct Content<'a> {
    parts: Vec<Part<'a>>,
}

#[derive(Serialize)]
struct Part<'a> {
    text: &'a str,
}

#[derive(Deserialize)]
struct BatchResponse {
    embeddings: Vec<EmbeddingValues>,
}

#[derive(Deserialize)]
struct EmbeddingValues {
    values: Vec<f64>,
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
impl EmbeddingProvider for GeminiProvider {
    fn model_name(&self) -> &str {
        &self.model
    }

    fn dimension(&self) -> Option<usize> {
        self.output_dimensionality
    }

    async fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f64>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }

        let url = format!("{}/models/{}:batchEmbedContents", self.base_url, self.model);
        let request = BatchRequest {
            requests: texts
                .iter()
                .map(|text| EmbedRequest {
                    model: format!("models/{}", self.model),
                    content: Content {
                        parts: vec![Part { text }],
                    },
                    output_dimensionality: self.output_dimensionality,
                })
                .collect(),
        };

        let response = self
            .retry
            .send(|| {
                self.client
                    .post(&url)
                    .header("x-goog-api-key", &self.api_key)
                    .json(&request)
            })
            .await
            .map_err(|error| {
                crate::http::send_failure(
                    error,
                    "Gemini",
                    self.timeout,
                    "Failed to send request to Gemini embeddings API",
                )
            })?;

        let status = response.status();
        if !status.is_success() {
            let body = crate::provider_error::error_body(response).await;
            if let Ok(err) = serde_json::from_str::<ErrorResponse>(&body) {
                return Err(crate::ProviderError::failure(format!(
                    "Gemini API error ({}): {}",
                    status, err.error.message
                )));
            }
            return Err(crate::ProviderError::failure(format!(
                "Gemini API error ({}): {}",
                status, body
            )));
        }
        let body = response
            .text()
            .await
            .context("Failed to read Gemini response body")?;

        let parsed: BatchResponse =
            serde_json::from_str(&body).context("Failed to parse Gemini embeddings response")?;
        let embeddings: Vec<Vec<f64>> = parsed.embeddings.into_iter().map(|e| e.values).collect();

        if embeddings.len() != texts.len() {
            bail!(
                "Gemini returned {} embeddings for {} inputs",
                embeddings.len(),
                texts.len()
            );
        }
        Ok(embeddings)
    }
}
