//! The HTTP client an embedding provider sends with, and how a failed send
//! is reported.

use std::time::Duration;

use anyhow::Context;

/// How long one embedding request may take, connection included, unless
/// the provider is given another limit.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// How long a connection may take to open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// A client whose requests stop after `timeout`.
pub(crate) fn client(provider: &str, timeout: Duration) -> anyhow::Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .build()
        .with_context(|| format!("Failed to build HTTP client for {provider} provider"))
}

/// The error for a request that got no answer: a request that ran out of
/// time says so and names the limit; anything else keeps `otherwise`.
pub(crate) fn send_failure(
    error: reqwest::Error,
    provider: &str,
    timeout: Duration,
    otherwise: &'static str,
) -> anyhow::Error {
    // A connection that could not open in time is a connection failure.
    let message = if error.is_timeout() && !error.is_connect() {
        format!("{provider} embeddings request timed out after {timeout:?}")
    } else {
        otherwise.to_owned()
    };
    anyhow::Error::new(error).context(message)
}
