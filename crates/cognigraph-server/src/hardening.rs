//! Production hardening: request metrics and per-IP rate limiting.
//!
//! Both are deliberately dependency-free: metrics render the Prometheus
//! text exposition format by hand, and rate limiting is a fixed-window
//! per-IP counter.

use crate::panic_boundary::Recover;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde::Serialize;

/// A recorded non-2xx response — the raw material for the console's
/// server-logs panel and, later, an outbound webhook sink.
#[derive(Debug, Clone, Serialize)]
pub struct ErrorEvent {
    /// Monotonic per-process sequence — a stable unique id (timestamps
    /// collide within a second) for ordering, client keys, and dedup.
    pub seq: u64,
    /// Unix seconds when the response was recorded.
    pub at: u64,
    pub method: String,
    pub path: String,
    pub status: u16,
    pub latency_ms: u64,
    /// The response's `error` field when it was our JSON error body, else
    /// a short snippet; empty when the body had none.
    pub message: String,
    /// The tenant the request belongs to: set once the caller is identified,
    /// whether the request was then served or rejected. `None` when no caller
    /// could be identified (a missing or invalid token) and for routes outside
    /// the auth gate. Such an event still records the path that was asked
    /// for, so on a multi-tenant server it is shown to a tenant admin only
    /// with that path redacted.
    pub tenant: Option<String>,
}

/// Bounded in-memory ring of recent non-2xx events. Intentionally
/// process-local and lossy: it is an at-a-glance operational aid, not an
/// audit log. (A durable/streamed sink — e.g. forwarding each `record`
/// to a Datadog Vector or other HTTP consumer — is the natural next step
/// and would hang off `record`.)
pub struct RecentErrors {
    events: Mutex<VecDeque<ErrorEvent>>,
    capacity: usize,
    seq: AtomicU64,
}

impl RecentErrors {
    pub fn new(capacity: usize) -> Self {
        Self {
            events: Mutex::new(VecDeque::with_capacity(capacity)),
            capacity,
            seq: AtomicU64::new(0),
        }
    }

    /// Stamp the event with the next sequence number and store it. The
    /// caller leaves `seq` at its default (0); this owns it.
    pub fn record(&self, mut event: ErrorEvent) {
        event.seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut events = self.events.lock().recover();
        if events.len() == self.capacity {
            events.pop_front();
        }
        events.push_back(event);
    }

    /// Newest first. With a `tenant`, only that tenant's events and the
    /// unattributed ones are returned; `None` means no filter (authentication
    /// disabled).
    ///
    /// `redact_unattributed` is set on a multi-tenant server: an unattributed
    /// event may be another tenant's request, so its path is cut down to the
    /// route it hit before a tenant admin sees it.
    pub fn snapshot(&self, tenant: Option<&str>, redact_unattributed: bool) -> Vec<ErrorEvent> {
        let events = self.events.lock().recover();
        events
            .iter()
            .rev()
            .filter_map(|event| match (tenant, &event.tenant) {
                (Some(caller), Some(event_tenant)) => {
                    (caller == event_tenant).then(|| event.clone())
                }
                (Some(_), None) if redact_unattributed => Some(ErrorEvent {
                    path: redacted_path(&event.path),
                    ..event.clone()
                }),
                (Some(_), None) | (None, _) => Some(event.clone()),
            })
            .collect()
    }
}

/// Keep the route, drop what was asked of it: `/api/documents/patients/p-1`
/// becomes `/api/documents/…`. Paths of one or two segments are routes
/// already and stay as they are.
fn redacted_path(path: &str) -> String {
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    let kept: Vec<&str> = segments.by_ref().take(2).collect();
    if segments.next().is_none() {
        return path.to_string();
    }
    format!("/{}/…", kept.join("/"))
}

/// Combined state for the metrics middleware: the Prometheus counters and
/// the recent-errors ring share one layer so every response is seen once.
#[derive(Clone)]
pub struct Observability {
    pub metrics: std::sync::Arc<Metrics>,
    pub errors: std::sync::Arc<RecentErrors>,
}

#[derive(Default)]
pub struct Metrics {
    pub requests_total: AtomicU64,
    pub responses_2xx: AtomicU64,
    pub responses_4xx: AtomicU64,
    pub responses_5xx: AtomicU64,
    pub duration_micros_sum: AtomicU64,
    pub started_unix: AtomicU64,
    /// Requests whose handler panicked, answered 500 by the panic boundary.
    pub handler_panics: AtomicU64,
}

impl Metrics {
    pub fn new() -> Self {
        let metrics = Self::default();
        metrics.started_unix.store(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or_default(),
            Ordering::Relaxed,
        );
        metrics
    }

    pub fn render(&self) -> String {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        let total = self.requests_total.load(Ordering::Relaxed);
        format!(
            "# TYPE cognigraph_requests_total counter\n\
             cognigraph_requests_total {total}\n\
             # TYPE cognigraph_responses_total counter\n\
             cognigraph_responses_total{{class=\"2xx\"}} {}\n\
             cognigraph_responses_total{{class=\"4xx\"}} {}\n\
             cognigraph_responses_total{{class=\"5xx\"}} {}\n\
             # TYPE cognigraph_request_duration_seconds summary\n\
             cognigraph_request_duration_seconds_sum {}\n\
             cognigraph_request_duration_seconds_count {total}\n\
             # TYPE cognigraph_handler_panics_total counter\n\
             cognigraph_handler_panics_total {}\n\
             # TYPE cognigraph_uptime_seconds gauge\n\
             cognigraph_uptime_seconds {}\n",
            self.responses_2xx.load(Ordering::Relaxed),
            self.responses_4xx.load(Ordering::Relaxed),
            self.responses_5xx.load(Ordering::Relaxed),
            self.duration_micros_sum.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.handler_panics.load(Ordering::Relaxed),
            now.saturating_sub(self.started_unix.load(Ordering::Relaxed)),
        )
    }
}

pub async fn record_metrics(
    State(obs): State<Observability>,
    req: Request,
    next: Next,
) -> Response {
    let Observability { metrics, errors } = obs;
    let start = Instant::now();
    metrics.requests_total.fetch_add(1, Ordering::Relaxed);
    // Captured before `req` is consumed; a non-2xx event reports these.
    let method = req.method().to_string();
    let path = req.uri().path().to_string();

    let response = next.run(req).await;
    let latency = start.elapsed();
    metrics
        .duration_micros_sum
        .fetch_add(latency.as_micros() as u64, Ordering::Relaxed);
    let status = response.status().as_u16();
    let counter = match status {
        200..=399 => &metrics.responses_2xx,
        400..=499 => &metrics.responses_4xx,
        _ => &metrics.responses_5xx,
    };
    counter.fetch_add(1, Ordering::Relaxed);

    // Only non-2xx/3xx responses are recorded and logged — the body is
    // buffered ONLY on this rare path, so the hot path never pays for it.
    if status >= 400 {
        let tenant = response
            .extensions()
            .get::<TenantTag>()
            .map(|tag| tag.0.clone());
        let latency_ms = latency.as_millis() as u64;

        // Read the start of the body for our JSON `error` message, then
        // rebuild the response so the client still gets all of it.
        let (parts, body) = response.into_parts();
        let (head, body) = peek_body(body, LOGGED_BODY_BYTES).await;
        let message = error_message(&head[..head.len().min(LOGGED_BODY_BYTES)]);

        if status >= 500 {
            tracing::warn!(%method, %path, status, latency_ms, tenant = ?tenant, error = %message, "request failed");
        } else {
            tracing::info!(%method, %path, status, latency_ms, tenant = ?tenant, error = %message, "request rejected");
        }
        errors.record(ErrorEvent {
            seq: 0, // stamped by RecentErrors::record
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or_default(),
            method,
            path,
            status,
            latency_ms,
            message,
            tenant,
        });
        return Response::from_parts(parts, body);
    }
    response
}

/// How much of an error body is read for the logged message. A larger
/// body still reaches the client whole; the message is then a snippet.
const LOGGED_BODY_BYTES: usize = 64 * 1024;

/// The first `limit` bytes of `body` (whole chunks, so possibly a little
/// more), and a body that gives the client every byte of the original,
/// including a failure partway through.
async fn peek_body(body: Body, limit: usize) -> (Bytes, Body) {
    let mut stream = body.into_data_stream();
    let mut head = Vec::new();
    while head.len() < limit {
        match stream.next().await {
            Some(Ok(chunk)) => head.extend_from_slice(&chunk),
            Some(Err(error)) => {
                let head = Bytes::from(head);
                let failed = futures_util::stream::iter([Ok(head.clone()), Err(error)]);
                return (head, Body::from_stream(failed));
            }
            None => {
                let head = Bytes::from(head);
                return (head.clone(), Body::from(head));
            }
        }
    }
    let head = Bytes::from(head);
    let rest = futures_util::stream::iter([Ok::<_, axum::Error>(head.clone())]).chain(stream);
    (head, Body::from_stream(rest))
}

/// The tenant a request resolved to, stamped onto the response by the auth
/// middleware so the outer metrics layer can attribute an error without
/// re-entering the tenant scope.
#[derive(Clone)]
pub struct TenantTag(pub String);

/// Pull a human message out of a non-2xx body: our error responses are
/// `{"error": "..."}`; anything else yields a short trimmed snippet.
fn error_message(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes)
        && let Some(error) = value.get("error").and_then(|v| v.as_str())
    {
        return error.to_string();
    }
    let text = String::from_utf8_lossy(bytes);
    text.trim().chars().take(200).collect()
}

/// Fixed-window rate limiter keyed by client address (see [`client_key`]).
/// The counts are dropped all at once when the window turns, and the map
/// holds at most `max_tracked` clients: a new client past that is refused
/// until the next window, so a flood of addresses cannot grow it.
pub struct RateLimiter {
    max_per_window: u32,
    window_secs: u64,
    max_tracked: usize,
    windows: Mutex<Window>,
}

/// The current window and each client's requests in it.
#[derive(Default)]
struct Window {
    number: u64,
    counts: HashMap<IpAddr, u32>,
}

/// Most client keys the limiter tracks in one window.
pub(crate) const MAX_TRACKED_CLIENTS: usize = 100_000;

/// The key a peer address is limited under: an IPv4 address as itself, an
/// IPv4-mapped IPv6 address (a dual-stack listener) as its IPv4 address,
/// and any other IPv6 address by its /64, the prefix one client is
/// usually routed, so it cannot spread requests over fresh addresses.
fn client_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let [a, b, c, d, ..] = v6.segments();
            IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
        }
        v4 => v4,
    }
}

impl RateLimiter {
    pub fn new(max_per_window: u32, window_secs: u64) -> Self {
        Self::with_max_tracked(max_per_window, window_secs, MAX_TRACKED_CLIENTS)
    }

    pub(crate) fn with_max_tracked(
        max_per_window: u32,
        window_secs: u64,
        max_tracked: usize,
    ) -> Self {
        Self {
            max_per_window,
            window_secs,
            max_tracked,
            windows: Mutex::new(Window::default()),
        }
    }

    /// Client keys held now.
    #[cfg(test)]
    pub(crate) fn tracked(&self) -> usize {
        self.windows.lock().recover().counts.len()
    }

    pub fn allow(&self, ip: IpAddr, now_unix: u64) -> bool {
        let number = now_unix / self.window_secs;
        let key = client_key(ip);
        let mut window = self.windows.lock().recover();
        if window.number != number {
            window.number = number;
            window.counts.clear();
        }
        let tracked = window.counts.len();
        match window.counts.get_mut(&key) {
            Some(count) => {
                *count = count.saturating_add(1);
                *count <= self.max_per_window
            }
            None if tracked >= self.max_tracked => false,
            None => {
                window.counts.insert(key, 1);
                self.max_per_window >= 1
            }
        }
    }
}

/// The probe paths the rate limiter never counts, matched exactly.
const PROBE_PATHS: &[&str] = &[
    "/health",
    "/health/database",
    "/health/jobs",
    "/health/promotions",
    "/metrics",
];

pub async fn rate_limit(
    State(limiter): State<std::sync::Arc<RateLimiter>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    if PROBE_PATHS.contains(&req.uri().path()) {
        return next.run(req).await;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    if !limiter.allow(addr.ip(), now) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(serde_json::json!({ "error": "rate limit exceeded" })),
        )
            .into_response();
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_fixed_window() {
        let limiter = RateLimiter::new(2, 60);
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        assert!(limiter.allow(ip, 1000));
        assert!(limiter.allow(ip, 1010));
        assert!(!limiter.allow(ip, 1015), "third request in window blocked");
        // Other IPs are independent.
        assert!(limiter.allow("10.0.0.2".parse().unwrap(), 1015));
        // Next window resets.
        assert!(limiter.allow(ip, 1080));
    }

    #[test]
    fn metrics_render_prometheus_text() {
        let metrics = Metrics::new();
        metrics.requests_total.fetch_add(3, Ordering::Relaxed);
        metrics.responses_2xx.fetch_add(2, Ordering::Relaxed);
        metrics.responses_5xx.fetch_add(1, Ordering::Relaxed);
        let text = metrics.render();
        assert!(text.contains("cognigraph_requests_total 3"));
        assert!(text.contains("cognigraph_responses_total{class=\"2xx\"} 2"));
        assert!(text.contains("cognigraph_responses_total{class=\"5xx\"} 1"));
        assert!(text.contains("cognigraph_uptime_seconds"));
    }
}

#[cfg(test)]
#[path = "hardening_log_tests.rs"]
mod log_tests;

#[cfg(test)]
#[path = "hardening_limiter_tests.rs"]
mod limiter_tests;

#[cfg(test)]
#[path = "hardening_poison_tests.rs"]
mod poison_tests;
