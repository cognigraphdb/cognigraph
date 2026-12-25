//! The layers every request passes before it reaches a route: the panic
//! boundary, tracing, CORS (only for the configured origins), the request timeout and the optional rate
//! limiter, with the metrics layer around all of them.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use tower::util::MapFutureLayer;
use tower_http::cors::CorsLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

use crate::hardening::{Observability, RateLimiter, rate_limit};
use crate::panic_boundary;
use crate::request_time::RequestTime;

/// Wrap the application in the request edge.
pub fn edge<S>(
    app: Router<S>,
    observability: Observability,
    timeout: Duration,
    limiter: Option<Arc<RateLimiter>>,
    cors: Option<CorsLayer>,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let metrics = observability.metrics.clone();
    let app = panic_boundary::catch(app, metrics).layer(TraceLayer::new_for_http());
    // Without a layer no CORS header is sent: only the same origin can read
    // an answer.
    let app = match cors {
        Some(cors) => app.layer(cors),
        None => app,
    };
    let app = app
        .layer(MapFutureLayer::new(move |request| {
            RequestTime::new(timeout).scope(request)
        }))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            timeout,
        ));
    let app = match limiter {
        Some(limiter) => app.layer(axum::middleware::from_fn_with_state(limiter, rate_limit)),
        None => app,
    };
    // Outermost, so a 408 from the timeout and a 429 from the limiter are
    // counted and logged like every other answer.
    panic_boundary::record(app, observability)
}

#[cfg(test)]
#[path = "edge_tests.rs"]
mod tests;
