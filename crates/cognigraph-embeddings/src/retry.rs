//! Bounded retry for provider HTTP calls.
//!
//! A call is retried when the provider answers 408, 429 or a transient 5xx
//! status, or when the request times out or cannot connect. Between
//! attempts the policy waits for the provider's `Retry-After` (seconds or an
//! HTTP date) when it sends one, otherwise for an exponential backoff with
//! jitter. A `Retry-After` longer than `max_retry_after` ends the retries:
//! the caller gets the provider's answer rather than a stalled request.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, SystemTime};

use reqwest::header::RETRY_AFTER;
use reqwest::{RequestBuilder, Response, StatusCode};

/// How often and how long a provider call is retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Attempts in total, the first included; 1 disables retry.
    pub attempts: u32,
    /// Backoff before the first retry; doubled for each further one.
    pub base_delay: Duration,
    /// Upper bound of one backoff.
    pub max_delay: Duration,
    /// Longest `Retry-After` that is waited for.
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(8),
            max_retry_after: Duration::from_secs(30),
        }
    }
}

/// Statuses that say "try again later" rather than "this request is wrong".
fn retryable_status(status: StatusCode) -> bool {
    status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
        || (status.is_server_error()
            && status != StatusCode::NOT_IMPLEMENTED
            && status != StatusCode::HTTP_VERSION_NOT_SUPPORTED)
}

fn retryable_error(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_connect()
}

/// The wait a `Retry-After` value asks for: whole seconds or an HTTP date
/// (a date already past means now). Anything else is ignored.
pub(crate) fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return value.parse().ok().map(Duration::from_secs);
    }
    let at = httpdate::parse_http_date(value).ok()?;
    Some(at.duration_since(now).unwrap_or(Duration::ZERO))
}

/// A uniform number in [0, 1) from a freshly keyed hasher.
fn jitter() -> f64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    (hasher.finish() >> 11) as f64 / (1u64 << 53) as f64
}

impl RetryPolicy {
    /// Backoff before retry `retry` (1-based): the base doubled per retry,
    /// capped, then a uniform draw from its upper half.
    pub(crate) fn backoff(&self, retry: u32) -> Duration {
        let full = self
            .base_delay
            .saturating_mul(1u32 << retry.saturating_sub(1).min(20))
            .min(self.max_delay);
        let half = full / 2;
        half + (full - half).mul_f64(jitter())
    }

    /// Send the request `build` makes, again after a retryable outcome,
    /// until it succeeds, fails for good or the attempts run out. The last
    /// outcome is returned as it came, so callers keep their error text.
    pub async fn send(&self, build: impl Fn() -> RequestBuilder) -> reqwest::Result<Response> {
        let mut attempt = 1;
        loop {
            let outcome = build().send().await;
            if attempt >= self.attempts {
                return outcome;
            }
            let wait = match &outcome {
                Ok(response) if retryable_status(response.status()) => {
                    let asked = response
                        .headers()
                        .get(RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| parse_retry_after(value, SystemTime::now()));
                    match asked {
                        Some(wait) if wait > self.max_retry_after => return outcome,
                        Some(wait) => wait,
                        None => self.backoff(attempt),
                    }
                }
                Err(error) if retryable_error(error) => self.backoff(attempt),
                _ => return outcome,
            };
            drop(outcome);
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }
}

#[cfg(test)]
#[path = "retry_tests.rs"]
mod retry_tests;

#[cfg(test)]
#[path = "provider_retry_tests.rs"]
mod provider_retry_tests;

#[cfg(test)]
#[path = "provider_error_tests.rs"]
mod provider_error_tests;

#[cfg(test)]
#[path = "provider_timeout_tests.rs"]
mod provider_timeout_tests;

#[cfg(all(test, feature = "openai", feature = "oauth"))]
#[path = "provider_response_tests.rs"]
mod provider_response_tests;
