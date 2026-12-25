//! The request panic boundary and the locks that survive a panic.
//!
//! A handler that panics would otherwise end its connection's task: the
//! client sees a reset connection, other requests on that connection fail
//! with it, and the metrics layer never sees the request. [`catch_panic`]
//! turns the panic into a 500 for that request only, counts it and logs it;
//! [`catch`] places it right around the handlers, inside the metrics layer
//! [`record`] adds, so the 500 is counted with the other responses and
//! appears in the recent-errors log.
//!
//! A `std` lock held across a panic is poisoned, and `.expect()` on it
//! would make every later request panic in turn. The server's `std` locks
//! take it with [`Recover::recover`] instead, which keeps the data: the
//! request path's maps, and the job, promotion, governance and neuron
//! locks, whose sections are single collection operations or sequences
//! with nothing that can panic between their steps (two locks taken one
//! inside the other recover together, so one poisoned lock cannot poison
//! the other).

use std::any::Any;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LockResult, PoisonError};
use std::task::{Context, Poll};

use axum::Json;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::hardening::{Metrics, Observability, record_metrics};

/// What a client is told when its request's handler panicked. The panic's
/// own message goes to the server log only.
pub const PANIC_MESSAGE: &str = "internal error: the request could not be completed";

/// Take a `std` lock whether or not an earlier holder panicked.
pub(crate) trait Recover<Guard> {
    fn recover(self) -> Guard;
}

impl<Guard> Recover<Guard> for LockResult<Guard> {
    fn recover(self) -> Guard {
        self.unwrap_or_else(PoisonError::into_inner)
    }
}

/// The panic boundary alone, to sit right around the handlers.
pub fn catch<S>(app: Router<S>, metrics: Arc<Metrics>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    app.layer(axum::middleware::from_fn_with_state(metrics, catch_panic))
}

/// The metrics layer alone: it counts and logs every answer of the layers
/// it wraps.
pub fn record<S>(app: Router<S>, observability: Observability) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    app.layer(axum::middleware::from_fn_with_state(
        observability,
        record_metrics,
    ))
}

/// Answer 500 for a request whose handler panicked, and count it.
pub async fn catch_panic(
    State(metrics): State<Arc<Metrics>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().to_string();
    let path = request.uri().path().to_string();
    match (CatchUnwind {
        inner: Box::pin(next.run(request)),
    })
    .await
    {
        Ok(response) => response,
        Err(payload) => {
            metrics.handler_panics.fetch_add(1, Ordering::Relaxed);
            tracing::error!(%method, %path, panic = %panic_text(payload.as_ref()), "request handler panicked");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": PANIC_MESSAGE, "code": "internal_error" })),
            )
                .into_response()
        }
    }
}

/// The text of a panic payload, when it has one.
fn panic_text(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic without a message")
}

/// Run `future` for a caller that has to go on after a panic. The error is
/// the panic's own text, for the server log.
#[cfg(feature = "enterprise")]
pub(crate) async fn contained<F: Future>(future: F) -> Result<F::Output, String> {
    let inner = Box::pin(future);
    CatchUnwind { inner }
        .await
        .map_err(|payload| panic_text(&*payload).to_string())
}

/// A future that ends with the panic's payload instead of unwinding
/// through its caller. It is not polled again after a panic.
struct CatchUnwind<F> {
    inner: Pin<Box<F>>,
}

impl<F: Future> Future for CatchUnwind<F> {
    type Output = Result<F::Output, Box<dyn Any + Send>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let inner = self.get_mut().inner.as_mut();
        match catch_unwind(AssertUnwindSafe(|| inner.poll(cx))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(output)) => Poll::Ready(Ok(output)),
            Err(payload) => Poll::Ready(Err(payload)),
        }
    }
}

#[cfg(test)]
#[path = "panic_boundary_tests.rs"]
mod tests;
