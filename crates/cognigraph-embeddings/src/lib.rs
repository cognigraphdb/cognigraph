//! Embedding providers for CogniGraph.
//!
//! Supports: OpenAI, Ollama, ONNX, Cloudflare, OAuth.

#[cfg(feature = "cloudflare")]
pub mod cloudflare;
#[cfg(feature = "ollama")]
pub mod completion;
pub mod gemini;
mod http;
#[cfg(feature = "oauth")]
pub mod oauth;
pub mod ollama;
#[cfg(feature = "onnx")]
pub mod onnx;
#[cfg(feature = "openai")]
pub mod openai;
mod provider_error;
pub mod retry;
mod vectors;

pub use http::DEFAULT_REQUEST_TIMEOUT;
pub use provider_error::{
    ERROR_BODY_LIMIT, LOG_DETAIL_LIMIT, ProviderError, is_provider_failure, log_excerpt, report,
};
pub use retry::RetryPolicy;

/// Trait for embedding providers.
///
/// Object-safe via `async_trait` so it can be stored as `dyn EmbeddingProvider`.
#[async_trait::async_trait]
pub trait EmbeddingProvider: Send + Sync {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>>;

    fn dimension(&self) -> Option<usize> {
        None
    }

    fn model_name(&self) -> &str {
        "default"
    }
}

#[cfg(all(test, feature = "openai", feature = "ollama"))]
#[path = "base_url_tests.rs"]
mod base_url_tests;
