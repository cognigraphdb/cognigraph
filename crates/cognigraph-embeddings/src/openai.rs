//! OpenAI embeddings provider.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{EmbeddingProvider, InputKind};

/// OpenAI-compatible embeddings provider.
///
/// Works with OpenAI API and any compatible endpoint (Azure, LiteLLM, Hugging
/// Face Text Embeddings Inference, vLLM). An empty key sends no
/// `Authorization` header.
pub struct OpenAiProvider {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
    retry: crate::RetryPolicy,
    timeout: std::time::Duration,
    dimension: crate::vectors::Dimension,
    /// The output size requested from the model, if any.
    dimensions: Option<usize>,
    input_hints: bool,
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
            // A trailing slash would make the request path `//embeddings`.
            base_url: base_url
                .map(|url| url.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "https://api.openai.com/v1".to_string()),
            model: model.unwrap_or_else(|| "text-embedding-3-small".to_string()),
            retry: crate::RetryPolicy::default(),
            timeout,
            dimension: crate::vectors::Dimension::new(None),
            dimensions: None,
            input_hints: false,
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

    /// Mark queries and documents the way this model expects (see
    /// [`EmbeddingProvider::embed_as`]); off by default.
    pub fn with_input_hints(mut self, on: bool) -> Self {
        self.input_hints = on;
        self
    }

    /// Ask the model for vectors of `dimensions` components (the `dimensions`
    /// request field, which reduced-size models such as OpenAI
    /// `text-embedding-3-*` accept) and refuse any answer of another length.
    /// `None`, the default, sends no field and takes the model's own size.
    pub fn with_dimensions(mut self, dimensions: Option<usize>) -> Self {
        self.dimensions = dimensions;
        self.dimension = crate::vectors::Dimension::new(dimensions);
        self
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
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<usize>,
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingData>,
}

#[derive(Deserialize)]
struct EmbeddingData {
    #[serde(default)]
    index: Option<usize>,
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

        let url = format!("{}/embeddings", self.base_url);

        let request = EmbeddingRequest {
            model: &self.model,
            input: texts,
            dimensions: self.dimensions,
        };

        let response = self
            .retry
            .send(|| {
                let request_builder = self.client.post(&url).json(&request);
                // A local OpenAI-compatible server often runs without
                // authentication; an empty key sends no header.
                if self.api_key.is_empty() {
                    request_builder
                } else {
                    request_builder.bearer_auth(&self.api_key)
                }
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

        let items = parsed
            .data
            .into_iter()
            .map(|d| (d.index, d.embedding))
            .collect();
        let embeddings = crate::vectors::place_by_index("OpenAI", items, texts.len())?;
        self.dimension.check("OpenAI", embeddings, texts.len())
    }
}
