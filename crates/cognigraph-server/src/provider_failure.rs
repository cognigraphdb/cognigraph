//! Provider failures reach a client as the fixed 502 of
//! [`CogniGraphError::ProviderUnavailable`]; the upstream text goes to the
//! server log, cut to [`cognigraph_embeddings::LOG_DETAIL_LIMIT`] bytes. A
//! provider that is not configured is the fixed 503 of
//! [`CogniGraphError::ProviderNotConfigured`].

use cognigraph_core::CogniGraphError;
use cognigraph_embeddings::report;

/// An embedding call failed. Every error from an embedding provider is the
/// provider's: it is logged with `context` and answered with the fixed error.
pub(crate) fn embedding_failure(context: &str, error: &anyhow::Error) -> CogniGraphError {
    report("embedding", context, error);
    CogniGraphError::ProviderUnavailable {
        provider: "embedding",
    }
}

/// No embedding provider is configured, so a route that embeds cannot run.
pub(crate) fn embedding_not_configured() -> CogniGraphError {
    CogniGraphError::ProviderNotConfigured {
        provider: "embedding",
        setting: "COGNIGRAPH_EMBEDDING_PROVIDER",
    }
}

/// A construct step that calls the completion provider failed. A provider
/// failure is logged and answered with the fixed error; any other error keeps
/// its text, as before. Only the Enterprise construct routes and jobs call
/// the completion provider.
#[cfg(feature = "enterprise")]
pub(crate) fn completion_step_failure(context: &str, error: &anyhow::Error) -> CogniGraphError {
    if cognigraph_embeddings::is_provider_failure(error) {
        report("completion", context, error);
        CogniGraphError::ProviderUnavailable {
            provider: "completion",
        }
    } else {
        CogniGraphError::BackendError(format!("{context}: {error}"))
    }
}

#[cfg(test)]
#[path = "provider_failure_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "provider_not_configured_tests.rs"]
mod not_configured_tests;
