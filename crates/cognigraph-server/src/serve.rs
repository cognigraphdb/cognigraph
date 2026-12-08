//! The HTTP accept loop: connection limits, request-head deadline and a
//! bounded graceful shutdown.
//!
//! `axum::serve` gives a connection no timer, so a client that sends part
//! of a request head (or nothing) holds a task and a file descriptor for
//! ever, and its graceful shutdown waits without a bound. This loop serves
//! the same router with hyper's connection builder and adds:
//!
//! - a request-head deadline: a connection whose first request has not
//!   reached the router within [`ServeLimits::header_read_timeout`] is
//!   closed (this also covers the HTTP version sniff, which has no timer of
//!   its own), and on HTTP/1 each later request head must arrive within the
//!   same time (hyper's `header_read_timeout`);
//! - a cap on open connections ([`ServeLimits::max_connections`]): past it
//!   the loop stops accepting until a connection closes, so new clients
//!   wait in the listen backlog;
//! - a shutdown deadline: at the signal the loop stops accepting, asks
//!   every connection to finish its in-flight requests and close, runs the
//!   caller's own drain (job checkpointing) at the same time, and returns
//!   when both are done or [`ServeLimits::shutdown_timeout`] has passed.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tower::ServiceExt;

/// The limits the accept loop enforces.
#[derive(Debug, Clone, Copy)]
pub struct ServeLimits {
    /// How long a connection may take to deliver a complete request head.
    pub header_read_timeout: Duration,
    /// Open connections at most; further clients wait to be accepted.
    pub max_connections: usize,
    /// How long shutdown waits for connections and the caller's drain.
    pub shutdown_timeout: Duration,
}

/// How the shutdown ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shutdown {
    /// Every connection closed and the caller's drain finished in time.
    Drained,
    /// The deadline passed first; what was still running is abandoned.
    DeadlinePassed,
}

/// Serve `app` on `listener` until `signal` resolves, then drain
/// connections and run `drain` concurrently, bounded by the shutdown
/// deadline.
pub async fn serve<D>(
    listener: TcpListener,
    app: Router,
    limits: ServeLimits,
    signal: impl Future<Output = ()>,
    drain: impl FnOnce() -> D,
) -> Shutdown
where
    D: Future<Output = ()>,
{
    let mut builder = Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(limits.header_read_timeout);
    let graceful = GracefulShutdown::new();
    let permits = Arc::new(Semaphore::new(limits.max_connections.max(1)));
    tokio::pin!(signal);

    loop {
        let permit = tokio::select! {
            permit = permits.clone().acquire_owned() => permit.expect("the connection semaphore is never closed"),
            () = &mut signal => break,
        };
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    // Out of descriptors or a connection reset before
                    // accept: wait a little instead of spinning.
                    tracing::warn!(%error, "accepting a connection failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            () = &mut signal => break,
        };
        let _ = stream.set_nodelay(true);
        let first_request = Arc::new(AtomicBool::new(false));
        let seen = first_request.clone();
        let service = app
            .clone()
            .map_request(move |mut request: axum::http::Request<Incoming>| {
                seen.store(true, Ordering::Release);
                request.extensions_mut().insert(ConnectInfo(peer));
                request
            });
        let connection = builder
            .serve_connection_with_upgrades(TokioIo::new(stream), TowerToHyperService::new(service))
            .into_owned();
        let connection = graceful.watch(connection);
        let head_deadline = limits.header_read_timeout;
        tokio::spawn(async move {
            let _permit = permit;
            serve_connection(connection, first_request, head_deadline, peer).await;
        });
    }
    drop(listener);
    tracing::info!("shutdown signal received, draining connections and checkpointing jobs");

    let both = async {
        tokio::join!(graceful.shutdown(), drain());
    };
    match tokio::time::timeout(limits.shutdown_timeout, both).await {
        Ok(()) => Shutdown::Drained,
        Err(_) => {
            tracing::warn!(
                deadline_secs = limits.shutdown_timeout.as_secs_f64(),
                open_connections = limits.max_connections - permits.available_permits(),
                "shutdown deadline passed; abandoning the connections and work still running"
            );
            Shutdown::DeadlinePassed
        }
    }
}

/// Run one connection, closing it if its first request has not reached the
/// router by the deadline.
async fn serve_connection<C, E>(
    connection: C,
    first_request: Arc<AtomicBool>,
    head_deadline: Duration,
    peer: SocketAddr,
) where
    C: Future<Output = Result<(), E>>,
    E: std::fmt::Display,
{
    tokio::pin!(connection);
    let finished = tokio::select! {
        result = &mut connection => Some(result),
        () = tokio::time::sleep(head_deadline) => None,
    };
    let result = match finished {
        Some(result) => result,
        None if !first_request.load(Ordering::Acquire) => {
            tracing::debug!(%peer, "closing a connection that sent no complete request head in time");
            return;
        }
        None => connection.await,
    };
    if let Err(error) = result {
        tracing::debug!(%peer, %error, "connection ended with an error");
    }
}

#[cfg(test)]
#[path = "serve_tests.rs"]
mod tests;
