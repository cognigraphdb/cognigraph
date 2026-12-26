//! A write that waits is an error only when the other side has taken nothing
//! for the length of the limit, whatever the system says about the write.
//!
//! Except where there is a socket, the clock stands still and moves on to the
//! next timer when nothing else is to be done, so each time is exact.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

const LIMIT: Duration = Duration::from_millis(40);

/// That many limits, and what a timer rounds up.
fn assert_took(took: Duration, limits: u32) {
    let expected = LIMIT * limits;
    let rounded = expected + Duration::from_millis(1);
    assert!((expected..=rounded).contains(&took), "{took:?}");
}

/// Takes nothing. What it says is left to take is one of `left` each time it is
/// asked, and the last one from then on.
struct Stuck {
    left: Mutex<VecDeque<Option<usize>>>,
}

impl Unsent for Stuck {
    fn unsent(&self) -> Option<usize> {
        let mut left = self.left.lock().unwrap();
        if left.len() > 1 {
            left.pop_front().unwrap()
        } else {
            left[0]
        }
    }
}

impl AsyncWrite for Stuck {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, _: &[u8]) -> Poll<io::Result<usize>> {
        Poll::Pending
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// How long a write to such a stream waits until it is an error.
async fn given_up_after(left: &[Option<usize>]) -> Duration {
    let mut stream = SendTimeout::new(
        Stuck {
            left: Mutex::new(left.iter().copied().collect()),
        },
        LIMIT,
        HeldStreams::default(),
    );
    let started = Instant::now();
    let write = poll_fn(|context| Pin::new(&mut stream).poll_write(context, b"answer"));
    let error = tokio::time::timeout(Duration::from_secs(10), write)
        .await
        .expect("given up")
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    started.elapsed()
}

#[tokio::test(start_paused = true)]
async fn a_client_that_takes_nothing_is_given_up_after_the_limit() {
    let took = given_up_after(&[Some(100)]).await;
    assert_took(took, 1);
}

#[tokio::test(start_paused = true)]
async fn a_client_that_takes_a_little_each_time_is_kept_until_it_stops() {
    let left = [100, 99, 98, 50, 1, 1].map(Some);
    let took = given_up_after(&left).await;
    assert_took(took, 5);
}

#[tokio::test(start_paused = true)]
async fn where_the_system_does_not_say_the_write_alone_counts() {
    let took = given_up_after(&[None]).await;
    assert_took(took, 1);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_socket_says_what_its_other_side_has_yet_to_take() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut server, _) = listener.accept().await.unwrap();
    assert_eq!(server.unsent(), Some(0));

    // Until the buffers of both sides are full.
    let mut written = 0;
    let piece = vec![b'x'; 1 << 16];
    while let Ok(result) = tokio::time::timeout(LIMIT * 5, server.write(&piece)).await {
        written += result.unwrap();
    }
    let full = server.unsent().unwrap();
    assert!(full > 0 && full <= written, "{full} of {written}");

    let mut rest = vec![0; written];
    client.read_exact(&mut rest).await.unwrap();
    let started = Instant::now();
    while server.unsent() != Some(0) {
        assert!(started.elapsed() < Duration::from_secs(10), "never empty");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Takes every write and has nothing to read. What it says is left to take is
/// one of `left` each time, as for [`Stuck`].
struct Slow(Stuck);

impl Unsent for Slow {
    fn unsent(&self) -> Option<usize> {
        self.0.unsent()
    }
}

impl AsyncRead for Slow {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Pending
    }
}

impl AsyncWrite for Slow {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// How long an HTTP/2 answer of which no more is taken stays, on a connection
/// that wrote 1,000 bytes and is only read from after that.
async fn http2_answer_given_up_after(left: &[Option<usize>]) -> Duration {
    let streams = HeldStreams::default();
    let held = Arc::new(());
    let in_body = held.clone();
    let pieces = futures_util::stream::repeat_with(move || {
        let _held = &in_body;
        Ok::<_, std::convert::Infallible>("piece")
    });
    let _body = streams.hold(axum::body::Body::from_stream(pieces));
    let left = Mutex::new(left.iter().copied().collect());
    let mut stream = SendTimeout::new(Slow(Stuck { left }), LIMIT, streams);
    let started = Instant::now();
    assert_eq!(stream.write(&[b'x'; 1_000]).await.unwrap(), 1_000);
    let gone = poll_fn(|context| {
        let mut bytes = [0; 8];
        let read = Pin::new(&mut stream).poll_read(context, &mut ReadBuf::new(&mut bytes));
        assert!(read.is_pending());
        if Arc::strong_count(&held) == 1 {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    });
    tokio::time::timeout(Duration::from_secs(10), gone)
        .await
        .expect("given up");
    started.elapsed()
}

/// Nothing is written any more, so only the reads can look after the answer.
#[tokio::test(start_paused = true)]
async fn an_http2_answer_is_given_up_while_the_connection_only_reads() {
    let took = http2_answer_given_up_after(&[Some(0)]).await;
    assert_took(took, 2);
}

#[tokio::test(start_paused = true)]
async fn an_http2_answer_is_kept_while_its_client_still_receives_it() {
    let left = [900, 800, 700, 700].map(Some);
    let took = http2_answer_given_up_after(&left).await;
    assert_took(took, 4);
}
