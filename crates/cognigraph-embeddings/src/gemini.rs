//! Google Gemini embeddings provider.
//!
//! With an API key it uses the Generative Language API `batchEmbedContents`
//! endpoint; on Vertex AI ([`crate::vertex`]) it calls `embedContent` once per
//! text, a bounded number at a time. The model is `gemini-embedding-2` by
//! default. Docs:
//! https://ai.google.dev/gemini-api/docs/models/gemini-embedding-2

use anyhow::{Context, Result};
use futures_util::{StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};

use crate::{EmbeddingProvider, InputKind};

pub struct GeminiProvider {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
    /// Vertex AI in place of the API key and base URL.
    vertex: Option<crate::vertex::Vertex>,
    /// Vertex requests in flight at once.
    concurrency: usize,
    model: String,
    /// Optional embedding size (Gemini supports Matryoshka truncation).
    output_dimensionality: Option<usize>,
    retry: crate::RetryPolicy,
    timeout: std::time::Duration,
    dimension: crate::vectors::Dimension,
    input_hints: bool,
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
            vertex: None,
            concurrency: crate::vertex::DEFAULT_EMBED_CONCURRENCY,
            output_dimensionality,
            retry: crate::RetryPolicy::default(),
            timeout,
            dimension: crate::vectors::Dimension::new(output_dimensionality),
            input_hints: false,
        })
    }

    /// Embed through Vertex AI with Application Default Credentials.
    pub fn vertex(
        vertex: crate::vertex::Vertex,
        model: Option<String>,
        output_dimensionality: Option<usize>,
    ) -> Result<Self> {
        let mut provider = Self::new(String::new(), None, model, output_dimensionality)?;
        provider.vertex = Some(vertex);
        Ok(provider)
    }

    /// Vertex requests one call keeps in flight (at least one; the default is
    /// [`crate::vertex::DEFAULT_EMBED_CONCURRENCY`]).
    pub fn with_concurrency(mut self, requests: usize) -> Self {
        self.concurrency = requests.max(1);
        self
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
    #[serde(skip_serializing_if = "Option::is_none")]
    task_type: Option<&'static str>,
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

/// One Vertex AI `embedContent` request.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VertexEmbedRequest<'a> {
    content: VertexContent<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_dimensionality: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    task_type: Option<&'static str>,
}

#[derive(Serialize)]
struct VertexContent<'a> {
    role: &'static str,
    parts: [Part<'a>; 1],
}

#[derive(Deserialize)]
struct VertexEmbedResponse {
    embedding: EmbeddingValues,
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

    fn query_identity(&self) -> String {
        let mark = self.input_hints.then(|| {
            if crate::input_hints::is_gemini_2(&self.model) {
                format!("prefix {}", crate::input_hints::GEMINI_2_QUERY)
            } else {
                format!("task {}", crate::input_hints::GEMINI_QUERY_TASK)
            }
        });
        crate::input_hints::query_identity(&self.model, mark.as_deref())
    }

    fn dimension(&self) -> Option<usize> {
        self.dimension.get()
    }

    async fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f64>>> {
        self.send(texts, None).await
    }

    async fn embed_as(&self, texts: &[&str], kind: InputKind) -> Result<Vec<Vec<f64>>> {
        if !self.input_hints {
            return self.send(texts, None).await;
        }
        if crate::input_hints::is_gemini_2(&self.model) {
            let prefix = match kind {
                InputKind::Query => crate::input_hints::GEMINI_2_QUERY,
                InputKind::Document => crate::input_hints::GEMINI_2_DOCUMENT,
            };
            let texts = crate::input_hints::prefixed(prefix, texts);
            let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
            return self.send(&texts, None).await;
        }
        let task = match kind {
            InputKind::Query => crate::input_hints::GEMINI_QUERY_TASK,
            InputKind::Document => crate::input_hints::GEMINI_DOCUMENT_TASK,
        };
        self.send(texts, Some(task)).await
    }
}

impl GeminiProvider {
    async fn send(&self, texts: &[&str], task_type: Option<&'static str>) -> Result<Vec<Vec<f64>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        if let Some(vertex) = &self.vertex {
            return self.send_vertex(vertex, texts, task_type).await;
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
                    task_type,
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
            return Err(api_error("Gemini API", response).await);
        }
        let body = response
            .text()
            .await
            .context("Failed to read Gemini response body")?;

        let parsed: BatchResponse =
            serde_json::from_str(&body).context("Failed to parse Gemini embeddings response")?;
        let embeddings: Vec<Vec<f64>> = parsed.embeddings.into_iter().map(|e| e.values).collect();

        self.dimension.check("Gemini", embeddings, texts.len())
    }

    /// One `embedContent` request per text, at most `concurrency` in flight,
    /// answers kept in input order. The first failure ends the call.
    async fn send_vertex(
        &self,
        vertex: &crate::vertex::Vertex,
        texts: &[&str],
        task_type: Option<&'static str>,
    ) -> Result<Vec<Vec<f64>>> {
        let url = vertex.model_url(&self.model, "embedContent");
        // A loop rather than a closure: the future must stay `Send` for any
        // lifetime under `async_trait`.
        let mut requests = Vec::with_capacity(texts.len());
        for text in texts {
            requests.push(self.embed_on_vertex(vertex, &url, text, task_type));
        }
        let embeddings: Vec<Vec<f64>> = futures_util::stream::iter(requests)
            .buffered(self.concurrency)
            .try_collect()
            .await?;
        self.dimension.check("Gemini", embeddings, texts.len())
    }

    async fn embed_on_vertex(
        &self,
        vertex: &crate::vertex::Vertex,
        url: &str,
        text: &str,
        task_type: Option<&'static str>,
    ) -> Result<Vec<f64>> {
        let request = VertexEmbedRequest {
            content: VertexContent {
                role: "user",
                parts: [Part { text }],
            },
            output_dimensionality: self.output_dimensionality,
            task_type,
        };
        let response = vertex
            .send(&self.retry, || self.client.post(url).json(&request))
            .await?
            .map_err(|error| {
                crate::http::send_failure(
                    error,
                    "Gemini",
                    self.timeout,
                    "Failed to send request to the Vertex AI embeddings API",
                )
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(api_error("Vertex AI", response).await);
        }
        let body = response
            .text()
            .await
            .context("Failed to read the Vertex AI response body")?;
        let parsed: VertexEmbedResponse = serde_json::from_str(&body)
            .context("Failed to parse the Vertex AI embeddings response")?;
        Ok(parsed.embedding.values)
    }
}

/// A provider failure from an unsuccessful answer: its status and the API's
/// own message, or the body when it has none.
async fn api_error(api: &str, response: reqwest::Response) -> anyhow::Error {
    let status = response.status();
    let body = crate::provider_error::error_body(response).await;
    let detail = match serde_json::from_str::<ErrorResponse>(&body) {
        Ok(err) => err.error.message,
        Err(_) => body,
    };
    crate::ProviderError::failure(format!("{api} error ({status}): {detail}"))
}
