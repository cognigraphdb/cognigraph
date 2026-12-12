//! Embedding providers for CogniGraph: one module per provider the server can
//! be configured with, as listed under `COGNIGRAPH_EMBEDDING_PROVIDER` in
//! docs/operations/configuration.md. Chat-completion clients are in
//! [`completion`].

pub mod completion;
pub mod gemini;
pub mod google_auth;
mod http;
mod input_hints;
pub mod ollama;
pub mod openai;
mod provider_error;
pub mod retry;
mod vectors;
pub mod vertex;

pub use http::DEFAULT_REQUEST_TIMEOUT;
pub use provider_error::{
    ERROR_BODY_LIMIT, LOG_DETAIL_LIMIT, ProviderError, is_provider_failure, log_excerpt, report,
};
pub use retry::RetryPolicy;

/// What a text is to retrieval: the search query, or a stored text that
/// queries are matched against (a document, a chunk, a side-view question).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    Query,
    Document,
}

/// Trait for embedding providers.
///
/// Object-safe via `async_trait` so it can be stored as `dyn EmbeddingProvider`.
#[async_trait::async_trait]
pub trait EmbeddingProvider: Send + Sync {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>>;

    /// Embed texts known to be queries or documents. A provider whose model
    /// is trained to tell them apart marks them when its input hints are on;
    /// otherwise, and by default, this is [`Self::embed`].
    async fn embed_as(&self, texts: &[&str], kind: InputKind) -> anyhow::Result<Vec<Vec<f64>>> {
        let _ = kind;
        self.embed(texts).await
    }

    fn dimension(&self) -> Option<usize> {
        None
    }

    fn model_name(&self) -> &str {
        "default"
    }

    /// What a query vector from this provider depends on besides the query
    /// text: the model, and how a query is marked for it when input hints
    /// are on. A cache of query vectors keys on this, so a change of model
    /// or of query marking computes new vectors. Without a query mark it is
    /// the model name.
    fn query_identity(&self) -> String {
        self.model_name().to_string()
    }
}

#[cfg(test)]
#[path = "base_url_tests.rs"]
mod base_url_tests;

#[cfg(test)]
#[path = "input_hints_tests.rs"]
mod input_hints_tests;

#[cfg(test)]
#[path = "openai_auth_tests.rs"]
mod openai_auth_tests;

#[cfg(test)]
#[path = "dimensions_tests.rs"]
mod dimensions_tests;

#[cfg(test)]
#[path = "query_identity_tests.rs"]
mod query_identity_tests;
