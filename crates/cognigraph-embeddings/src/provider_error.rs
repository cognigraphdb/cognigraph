//! Provider failures: the upstream's own text goes to the server log, never to
//! an API client.
//!
//! A provider that fails or answers with something unusable returns a
//! [`ProviderError`]. Its text keeps the upstream status and body (up to
//! [`ERROR_BODY_LIMIT`] bytes) for the operator's log and terminal; a server
//! that finds one in an error's chain answers with a fixed message instead.

use std::fmt;

/// Most bytes of an upstream error body read into memory. An HTML error page
/// or a proxy's dump is cut here rather than buffered whole.
pub const ERROR_BODY_LIMIT: usize = 8 * 1024;

/// Most bytes of a provider failure written to the server log.
pub const LOG_DETAIL_LIMIT: usize = 1024;

/// A provider's call failed or its answer could not be used. The text is the
/// whole cause chain, for logs; it is not for API responses.
#[derive(Debug)]
pub struct ProviderError(String);

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProviderError {}

impl ProviderError {
    /// Mark an error as the provider's, keeping its whole text. An error
    /// already marked is returned unchanged.
    pub fn wrap(error: anyhow::Error) -> anyhow::Error {
        if is_provider_failure(&error) {
            error
        } else {
            anyhow::Error::new(ProviderError(format!("{error:#}")))
        }
    }

    pub(crate) fn failure(message: String) -> anyhow::Error {
        anyhow::Error::new(ProviderError(message))
    }
}

/// Whether a provider failure is anywhere in the error's chain.
pub fn is_provider_failure(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<ProviderError>())
}

/// The first [`LOG_DETAIL_LIMIT`] bytes of a text, cut on a character boundary.
pub fn log_excerpt(text: &str) -> &str {
    if text.len() <= LOG_DETAIL_LIMIT {
        return text;
    }
    let mut end = LOG_DETAIL_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Log a provider failure at warning level: which provider, what the server
/// was doing, and an excerpt of the cause chain.
pub fn report(provider: &str, context: &str, error: &anyhow::Error) {
    let detail = format!("{error:#}");
    tracing::warn!(
        provider,
        context,
        detail = log_excerpt(&detail),
        truncated = detail.len() > LOG_DETAIL_LIMIT,
        "provider failed"
    );
}

/// An upstream error body, read up to [`ERROR_BODY_LIMIT`] bytes. A body that
/// cannot be read reads as empty; invalid UTF-8 is replaced.
pub(crate) async fn error_body(mut response: reqwest::Response) -> String {
    let mut bytes = Vec::new();
    while bytes.len() < ERROR_BODY_LIMIT {
        match response.chunk().await {
            Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
            _ => break,
        }
    }
    bytes.truncate(ERROR_BODY_LIMIT);
    String::from_utf8_lossy(&bytes).into_owned()
}
