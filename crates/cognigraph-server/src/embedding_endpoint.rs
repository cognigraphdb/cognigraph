//! Where the `openai` embedding provider sends its requests, and with which
//! key.
//!
//! Embeddings share `OPENAI_BASE_URL` and `OPENAI_API_KEY` with the completion
//! lane unless `COGNIGRAPH_EMBEDDING_BASE_URL` gives them their own
//! OpenAI-compatible endpoint, such as a local Text Embeddings Inference
//! sidecar. A separate endpoint receives only `COGNIGRAPH_EMBEDDING_API_KEY`,
//! or no key at all: the completion key never goes to another host.

use cognigraph_core::settings::SettingError;

use crate::config::EmbeddingProvider;

const BASE: &str = "COGNIGRAPH_EMBEDDING_BASE_URL";
const KEY: &str = "COGNIGRAPH_EMBEDDING_API_KEY";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenAiEmbeddingEndpoint {
    /// Bearer token; empty sends no `Authorization` header.
    pub api_key: String,
    /// Base URL without a trailing slash; `None` is OpenAI's own.
    pub base_url: Option<String>,
    /// Whether the endpoint came from `COGNIGRAPH_EMBEDDING_BASE_URL`.
    pub separate: bool,
}

pub(crate) struct EndpointSettings<'a> {
    pub provider: EmbeddingProvider,
    pub embedding_base_url: Option<&'a str>,
    pub embedding_api_key: Option<&'a str>,
    pub openai_base_url: Option<&'a str>,
    pub openai_api_key: Option<&'a str>,
}

fn refusal(name: &str, problem: impl Into<String>) -> SettingError {
    SettingError {
        name: name.to_owned(),
        problem: problem.into(),
    }
}

fn base_url(base: &str) -> Result<String, SettingError> {
    let invalid = || {
        refusal(
            BASE,
            "must be an absolute http or https URL without a query or fragment",
        )
    };
    // `Uri` drops a fragment without a word, so it is refused first.
    let base = base.trim();
    if base.contains('#') {
        return Err(invalid());
    }
    let uri: axum::http::Uri = base.parse().map_err(|_| invalid())?;
    if !matches!(uri.scheme_str(), Some("http" | "https"))
        || uri.host().is_none_or(str::is_empty)
        || uri.query().is_some()
    {
        return Err(invalid());
    }
    Ok(base.trim_end_matches('/').to_owned())
}

/// The `openai` provider's endpoint; `None` for any other provider.
/// With embeddings off the settings are accepted and still checked, so
/// embeddings are switched with the provider alone; Gemini and Ollama
/// would ignore them, so they are refused there.
pub(crate) fn openai_embedding_endpoint(
    settings: &EndpointSettings,
) -> Result<Option<OpenAiEmbeddingEndpoint>, SettingError> {
    if settings.provider == EmbeddingProvider::None {
        if let Some(base) = settings.embedding_base_url {
            base_url(base)?;
        }
        return Ok(None);
    }
    if settings.provider != EmbeddingProvider::OpenAi {
        for (name, value) in [
            (BASE, settings.embedding_base_url),
            (KEY, settings.embedding_api_key),
        ] {
            if value.is_some() {
                return Err(refusal(
                    name,
                    "applies only to COGNIGRAPH_EMBEDDING_PROVIDER=openai, the \
                     OpenAI-compatible protocol",
                ));
            }
        }
        return Ok(None);
    }
    if let Some(base) = settings.embedding_base_url {
        return Ok(Some(OpenAiEmbeddingEndpoint {
            api_key: settings.embedding_api_key.unwrap_or_default().to_owned(),
            base_url: Some(base_url(base)?),
            separate: true,
        }));
    }
    let api_key = settings
        .embedding_api_key
        .or(settings.openai_api_key)
        .ok_or_else(|| {
            refusal(
                "OPENAI_API_KEY",
                format!(
                    "is required by COGNIGRAPH_EMBEDDING_PROVIDER=openai at the OpenAI \
                     endpoint; set {KEY} for a key used by embeddings only, or {BASE} \
                     for another OpenAI-compatible endpoint"
                ),
            )
        })?;
    Ok(Some(OpenAiEmbeddingEndpoint {
        api_key: api_key.to_owned(),
        base_url: settings.openai_base_url.map(str::to_owned),
        separate: false,
    }))
}

#[cfg(test)]
#[path = "embedding_endpoint_tests.rs"]
mod tests;
