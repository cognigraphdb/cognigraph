//! A connection whose client takes nothing of what is written to it for a
//! while is an error, so that it is closed.
//!
//! Without that an answer stays in memory for as long as the connection does:
//! for ever, when the client is a laptop that went to sleep.
//!
//! That no write gets anywhere is not enough to tell. The system calls a
//! connection writable again when a good part of its buffer is free, which can
//! take a client that reads slowly longer than the limit. So the system is asked
//! how much the client has yet to take, and only when that has not become less
//! is it an error.
//!
//! The answers of an HTTP/2 connection can be stuck without a write that waits.
//! The stream, which is asked for whatever happens on the connection, looks
//! after them too (`held_streams.rs`).

use std::io::{self, IoSlice};
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::{Instant, Sleep, sleep};

use crate::held_streams::{HeldStreams, Progress};

/// A stream that knows how much of what was written to it the other side has
/// yet to take. `None` where the system does not say.
pub(crate) trait Unsent {
    fn unsent(&self) -> Option<usize>;
}

impl Unsent for TcpStream {
    fn unsent(&self) -> Option<usize> {
        unsent_bytes(self)
    }
}

/// Bytes in the send queue of a socket that were not acknowledged.
#[cfg(target_os = "linux")]
fn unsent_bytes(stream: &TcpStream) -> Option<usize> {
    use std::os::fd::AsRawFd;
    let mut bytes: libc::c_int = 0;
    // SAFETY: the descriptor is open while `stream` is borrowed, and the call
    // writes one `c_int`, for which `bytes` has room.
    let result = unsafe { libc::ioctl(stream.as_raw_fd(), libc::TIOCOUTQ, &raw mut bytes) };
    (result == 0).then(|| usize::try_from(bytes).ok()).flatten()
}

/// Bytes in the send queue of a socket that were not acknowledged.
#[cfg(target_os = "macos")]
fn unsent_bytes(stream: &TcpStream) -> Option<usize> {
    use std::os::fd::AsRawFd;
    let mut bytes: libc::c_int = 0;
    let mut length = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: the descriptor is open while `stream` is borrowed, and the call
    // writes at most `length` bytes, for which `bytes` has room.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_NWRITE,
            (&raw mut bytes).cast(),
            &raw mut length,
        )
    };
    (result == 0).then(|| usize::try_from(bytes).ok()).flatten()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn unsent_bytes(_: &TcpStream) -> Option<usize> {
    None
}

/// A wait for the stream to take something.
struct Wait {
    until: Pin<Box<Sleep>>,
    /// What the other side had yet to take when the wait began.
    unsent: Option<usize>,
}

/// The next look at the answers of an HTTP/2 connection.
struct Look {
    next: Pin<Box<Sleep>>,
    /// What the last one found.
    before: Progress,
}

pub(crate) struct SendTimeout<S> {
    stream: S,
    limit: Duration,
    /// Made only when a write does not get through: most connections never wait.
    waiting: Option<Wait>,
    written: u64,
    streams: HeldStreams,
    look: Option<Look>,
}

impl<S: Unsent> SendTimeout<S> {
    /// `streams` are the answers that are sent over this stream, as far as
    /// they are HTTP/2 ones.
    pub fn new(stream: S, limit: Duration, streams: HeldStreams) -> Self {
        Self {
            stream,
            limit,
            waiting: None,
            written: 0,
            streams,
            look: None,
        }
    }

    /// Looks after the HTTP/2 answers, once in each limit. One that is stuck is
    /// given up within two.
    fn look(&mut self, context: &mut Context<'_>) {
        if !self.streams.any() {
            return;
        }
        let look = self.look.get_or_insert_with(|| Look {
            next: Box::pin(sleep(self.limit)),
            before: Progress::default(),
        });
        while look.next.as_mut().poll(context).is_ready() {
            let unsent = self.stream.unsent().unwrap_or(0) as u64;
            let now = Progress {
                written: self.written,
                received: self.written.saturating_sub(unsent),
            };
            self.streams.look(look.before, now);
            look.before = now;
            look.next.as_mut().reset(Instant::now() + self.limit);
        }
    }

    /// Notes what a write gave.
    fn wrote(
        &mut self,
        context: &mut Context<'_>,
        written: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        if let Poll::Ready(Ok(count)) = &written {
            self.written += *count as u64;
        }
        self.look(context);
        self.check(context, written)
    }

    /// What a write gave, or the error when the client has taken nothing for
    /// the length of the limit.
    fn check<T>(
        &mut self,
        context: &mut Context<'_>,
        written: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if written.is_ready() {
            self.waiting = None;
            return written;
        }
        let wait = self.waiting.get_or_insert_with(|| Wait {
            until: Box::pin(sleep(self.limit)),
            unsent: self.stream.unsent(),
        });
        loop {
            ready!(wait.until.as_mut().poll(context));
            let unsent = self.stream.unsent();
            if unsent >= wait.unsent {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the client takes nothing of its answer",
                )));
            }
            wait.unsent = unsent;
            wait.until.as_mut().reset(Instant::now() + self.limit);
        }
    }
}

impl<S: AsyncRead + Unsent + Unpin> AsyncRead for SendTimeout<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.look(context);
        Pin::new(&mut self.stream).poll_read(context, buffer)
    }
}

impl<S: AsyncWrite + Unsent + Unpin> AsyncWrite for SendTimeout<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write(context, bytes);
        self.wrote(context, written)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        slices: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write_vectored(context, slices);
        self.wrote(context, written)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

#[cfg(test)]
#[path = "send_timeout_tests.rs"]
mod tests;
