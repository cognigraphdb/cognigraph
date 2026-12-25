//! HTTP/2 answers whose client takes nothing of them.
//!
//! An HTTP/2 client says how much it will take of each answer. As long as it
//! says nothing, nothing is written: no write waits that could time out
//! (`send_timeout.rs`), and the client may still answer every ping. Its answer
//! would stay in memory, and keep new queries waiting (`sending.rs`), for as
//! long as the connection is open.
//!
//! So a connection looks at its answers from time to time and gives up those of
//! which nothing was taken since it last looked. Only these: behind a proxy the
//! other streams of the connection belong to other clients.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context, Poll, ready};

use axum::body::{Body, Bytes, HttpBody};
use hyper::body::{Frame, SizeHint};

/// A body is handed over in pieces of at most this size, so that a client that
/// takes little at a time is seen to take it.
const PIECE: usize = 16 * 1024;

/// How far a connection has come with what it writes, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Progress {
    pub written: u64,
    /// Of these, what the other side has received.
    pub received: u64,
}

/// The answers of one connection that are not sent yet.
#[derive(Clone, Default)]
pub(crate) struct HeldStreams(Arc<Streams>);

#[derive(Default)]
struct Streams {
    /// Whether there ever was one: there is none on an HTTP/1 connection.
    any: AtomicBool,
    held: Mutex<Vec<Weak<Mutex<Held>>>>,
}

struct Held {
    /// `None` once it was given up.
    body: Option<Body>,
    /// Of the last piece of the body, what was not handed over.
    rest: Bytes,
    /// The body has nothing to hand over yet, which is not the client's doing.
    waits_for_body: bool,
    /// Whether something was handed over since the last look.
    taken: bool,
    /// No byte of it was written after this many of the connection.
    written_by: u64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl HeldStreams {
    pub fn any(&self) -> bool {
        self.0.any.load(Ordering::Relaxed)
    }

    /// `body`, looked after until it is sent or dropped.
    pub fn hold(&self, body: Body) -> Body {
        let held = Arc::new(Mutex::new(Held {
            body: Some(body),
            rest: Bytes::new(),
            waits_for_body: false,
            taken: true,
            written_by: 0,
        }));
        let mut all = lock(&self.0.held);
        all.retain(|one| one.strong_count() > 0);
        all.push(Arc::downgrade(&held));
        self.0.any.store(true, Ordering::Relaxed);
        Body::new(HeldBody(held))
    }

    /// Gives up each answer of which nothing was taken between the two looks,
    /// unless what was taken before is still on its way to the client.
    pub fn look(&self, before: Progress, now: Progress) {
        lock(&self.0.held).retain(|one| {
            let Some(held) = one.upgrade() else {
                return false;
            };
            let mut held = lock(&held);
            let on_its_way = now.received < held.written_by && now.received > before.received;
            if held.taken {
                held.taken = false;
                held.written_by = now.written;
            } else if !held.waits_for_body && !on_its_way {
                tracing::debug!("an HTTP/2 client takes nothing of an answer, which is given up");
                held.body = None;
                held.rest = Bytes::new();
                return false;
            }
            true
        });
    }
}

struct HeldBody(Arc<Mutex<Held>>);

impl HttpBody for HeldBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let mut held = lock(&self.0);
        let held = &mut *held;
        let Some(body) = &mut held.body else {
            // Ends the stream with a reset, not as if the answer were complete.
            return Poll::Ready(Some(Err(axum::Error::new(io::Error::new(
                io::ErrorKind::TimedOut,
                "the client took nothing of its answer",
            )))));
        };
        if held.rest.is_empty() {
            held.waits_for_body = true;
            let next = ready!(Pin::new(body).poll_frame(context));
            held.waits_for_body = false;
            match next.map(|frame| frame.map(Frame::into_data)) {
                Some(Ok(Ok(data))) => held.rest = data,
                Some(Ok(Err(other))) => return Poll::Ready(Some(Ok(other))),
                Some(Err(error)) => return Poll::Ready(Some(Err(error))),
                None => return Poll::Ready(None),
            }
        }
        held.taken = true;
        let piece = held.rest.split_to(held.rest.len().min(PIECE));
        Poll::Ready(Some(Ok(Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        let held = lock(&self.0);
        held.rest.is_empty() && held.body.as_ref().is_some_and(HttpBody::is_end_stream)
    }

    fn size_hint(&self) -> SizeHint {
        let held = lock(&self.0);
        let rest = held.rest.len() as u64;
        let body = held.body.as_ref().map(HttpBody::size_hint);
        let mut hint = SizeHint::new();
        if let Some(body) = body {
            hint.set_lower(body.lower() + rest);
            if let Some(upper) = body.upper() {
                hint.set_upper(upper + rest);
            }
        }
        hint
    }
}

#[cfg(test)]
#[path = "held_streams_tests.rs"]
mod tests;
