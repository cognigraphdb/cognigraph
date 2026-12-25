//! A client that takes nothing of its answer is disconnected, and with that
//! the answer leaves the memory. One that is slow, but goes on, is not.

use super::*;
use std::pin::Pin;
use std::sync::atomic::AtomicUsize;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::response::Response;
use hyper::body::Frame;

pub(super) const PIECE: usize = 1 << 20;
const PIECES: usize = 48;
/// How long a client may take nothing in these tests.
pub(super) const SEND: Duration = Duration::from_millis(600);

/// An answer larger than what the system buffers for a connection. `held`
/// counts the bodies that exist.
struct Large {
    left: usize,
    held: Arc<AtomicUsize>,
}

impl Drop for Large {
    fn drop(&mut self) {
        self.held.fetch_sub(1, Ordering::SeqCst);
    }
}

impl hyper::body::Body for Large {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        self.left -= 1;
        Poll::Ready(Some(Ok(Frame::data(vec![b'x'; PIECE].into()))))
    }
}

/// A server whose `/large` answers with a [`Large`], and how many it holds.
/// `/medium` is one piece of it, and `/halves` waits long between its two.
pub(super) async fn server() -> (SocketAddr, Arc<AtomicUsize>, oneshot::Sender<()>) {
    server_with(SEND).await
}

async fn server_with(
    send_timeout: Duration,
) -> (SocketAddr, Arc<AtomicUsize>, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let held = Arc::new(AtomicUsize::new(0));
    let counted = held.clone();
    let of = move |left: usize| {
        let held = counted.clone();
        move || {
            let held = held.clone();
            async move {
                held.fetch_add(1, Ordering::SeqCst);
                Response::new(Body::new(Large { left, held }))
            }
        }
    };
    let halves = || async {
        let halves = futures_util::stream::unfold(0, |count| async move {
            if count == 1 {
                tokio::time::sleep(SEND * 3).await;
            }
            let half = Ok::<_, std::convert::Infallible>("half");
            (count < 2).then_some((half, count + 1))
        });
        Response::new(Body::from_stream(halves))
    };
    let slow = || async {
        tokio::time::sleep(SEND * 3).await;
        "slow"
    };
    let app = Router::new()
        .route("/large", get(of(PIECES)))
        .route("/medium", get(of(1)))
        .route("/halves", get(halves))
        .route("/slow", get(slow))
        .route("/fine", get(|| async { "fine" }));
    let (stop, stopped) = oneshot::channel::<()>();
    let limits = ServeLimits {
        send_timeout,
        ..ample_head()
    };
    tokio::spawn(async move {
        let signal = async move {
            let _ = stopped.await;
        };
        serve(listener, app, limits, signal, || async {}).await
    });
    (addr, held, stop)
}

async fn ask(addr: SocketAddr, path: &str) -> TcpStream {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let head = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    stream
}

async fn wait_for(held: &AtomicUsize, count: usize) -> Duration {
    let started = Instant::now();
    while held.load(Ordering::SeqCst) != count {
        assert!(started.elapsed() < Duration::from_secs(10), "never {count}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    started.elapsed()
}

#[tokio::test]
async fn an_answer_that_nobody_reads_is_given_up() {
    let (addr, held, _stop) = server().await;
    let mut stream = ask(addr, "/large").await;
    wait_for(&held, 1).await;
    let took = wait_for(&held, 0).await;
    assert!(took >= SEND - Duration::from_millis(100), "{took:?}");
    // What the system had buffered still arrives, and then the end.
    let mut text = Vec::new();
    let _ = stream.read_to_end(&mut text).await;
    assert!(text.len() < PIECES * PIECE, "{} bytes", text.len());
}

#[tokio::test]
async fn an_answer_that_is_read_slowly_arrives_whole() {
    let (addr, _, _stop) = server().await;
    let mut stream = ask(addr, "/large").await;
    let started = Instant::now();
    let mut chunk = vec![0; 2 * PIECE];
    let mut count = 0;
    loop {
        let read = stream.read(&mut chunk).await.unwrap();
        if read == 0 {
            break;
        }
        count += chunk[..read].iter().filter(|byte| **byte == b'x').count();
        // Three times the limit in all, a fraction of it each time.
        if started.elapsed() < SEND * 3 {
            tokio::time::sleep(SEND / 10).await;
        }
    }
    assert_eq!(count, PIECES * PIECE);
    assert!(started.elapsed() > SEND * 2, "{:?}", started.elapsed());
}

#[tokio::test]
async fn the_time_until_the_answer_begins_does_not_count() {
    let (addr, _, _stop) = server().await;
    let mut stream = ask(addr, "/slow").await;
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    assert!(text.ends_with("slow"), "{text}");
}

/// Over HTTP/2 a client can be gone with nothing left to write to it, so it is
/// asked whether it is still there.
#[tokio::test]
async fn an_http2_client_that_does_not_answer_a_ping_is_disconnected() {
    let limit = Duration::from_millis(100);
    let (addr, _, _stop) = server_with(limit).await;
    let started = Instant::now();
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut bytes = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    bytes.extend([0, 0, 0, 4, 0, 0, 0, 0, 0]); // SETTINGS, empty
    // GET http /fine, authority "test", in one HEADERS frame.
    let mut head = vec![0x82, 0x86, 0x44, 5];
    head.extend(b"/fine");
    head.extend([0x41, 4]);
    head.extend(b"test");
    bytes.extend([0, 0, head.len() as u8, 1, 0x05, 0, 0, 0, 1]);
    bytes.extend(head);
    stream.write_all(&bytes).await.unwrap();
    let mut text = Vec::new();
    let read = stream.read_to_end(&mut text);
    let _ = tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .expect("the connection is closed");
    assert!(text.windows(4).any(|four| four == b"fine"), "it answered");
    // It has longer than for a write: the ping may stand behind a lot.
    assert!(started.elapsed() > limit * 5);
}
