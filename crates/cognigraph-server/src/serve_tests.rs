//! The accept loop closes connections that do not deliver a request head
//! in time, caps open connections, keeps the peer address, and ends its
//! shutdown by the deadline while draining connections and the caller's
//! work together.

use std::time::Instant;

use axum::routing::get;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use super::*;

#[path = "serve_http2_tests.rs"]
mod http2;
#[path = "serve_unread_tests.rs"]
mod unread;

const HEAD: Duration = Duration::from_millis(300);
/// How long `/slow` runs. A test that compares it with another wait of the
/// same length leaves most of one such wait for a machine that stalls.
const SLOW: Duration = Duration::from_millis(2_000);
/// Above any wait a test causes, below every wait it must not see.
const PROMPT: Duration = Duration::from_secs(4);

/// `started` is notified when a slow request has reached its handler.
fn app(started: Arc<Notify>) -> Router {
    let slow_started = started.clone();
    Router::new()
        .route("/fine", get(|| async { "fine" }))
        .route(
            "/peer",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
        )
        .route(
            "/slow",
            get(move || async move {
                slow_started.notify_one();
                tokio::time::sleep(SLOW).await;
                "slow"
            }),
        )
        .route(
            "/stuck",
            get(move || async move {
                started.notify_one();
                tokio::time::sleep(Duration::from_secs(30)).await;
                "stuck"
            }),
        )
}

struct Server {
    addr: SocketAddr,
    request_started: Arc<Notify>,
    stop: Option<oneshot::Sender<()>>,
    done: JoinHandle<(Shutdown, Duration)>,
}

impl Server {
    async fn start(limits: ServeLimits, drain: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let request_started = Arc::new(Notify::new());
        let app = app(request_started.clone());
        let done = tokio::spawn(async move {
            let signalled = Arc::new(std::sync::Mutex::new(None::<Instant>));
            let mark = signalled.clone();
            let signal = async move {
                let _ = stopped.await;
                *mark.lock().unwrap() = Some(Instant::now());
            };
            let shutdown = serve(listener, app, limits, signal, move || async move {
                tokio::time::sleep(drain).await;
            })
            .await;
            let since = signalled.lock().unwrap().expect("signalled").elapsed();
            (shutdown, since)
        });
        Self {
            addr,
            request_started,
            stop: Some(stop),
            done,
        }
    }

    async fn stop(mut self) -> (Shutdown, Duration) {
        self.stop.take().unwrap().send(()).unwrap();
        self.done.await.unwrap()
    }
}

fn limits() -> ServeLimits {
    ServeLimits {
        header_read_timeout: HEAD,
        send_timeout: Duration::from_secs(30),
        max_connections: 64,
        shutdown_timeout: Duration::from_secs(5),
    }
}

/// A head deadline no test reaches, for connections that must stay open.
fn ample_head() -> ServeLimits {
    ServeLimits {
        header_read_timeout: Duration::from_secs(30),
        ..limits()
    }
}

/// Read one response: the head, then a `Content-Length` body.
async fn response(stream: &mut TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).await.unwrap();
        assert!(read > 0, "connection closed before a response");
        buffer.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&buffer).to_string();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            if buffer.len() >= end + 4 + length {
                return text;
            }
        }
    }
}

/// Wait until the server closes `stream`; returns the time since `started`,
/// taken before the server could start its own clock.
async fn closed_within(stream: &mut TcpStream, started: Instant, limit: Duration) -> Duration {
    let mut chunk = [0u8; 64];
    match tokio::time::timeout(limit, stream.read(&mut chunk)).await {
        Ok(Ok(0)) | Ok(Err(_)) => started.elapsed(),
        Ok(Ok(read)) => panic!("unexpected {read} bytes"),
        Err(_) => panic!("the connection was still open after {limit:?}"),
    }
}

async fn get_path(addr: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: test\r\n\r\n").as_bytes())
        .await
        .unwrap();
    response(&mut stream).await
}

#[tokio::test]
async fn a_partial_request_line_is_closed_after_the_head_deadline() {
    let server = Server::start(limits(), Duration::ZERO).await;
    let started = Instant::now();
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    stream.write_all(b"GET /fine HT").await.unwrap();
    let took = closed_within(&mut stream, started, Duration::from_secs(5)).await;
    assert!(took >= HEAD - Duration::from_millis(50), "{took:?}");
    // The server still answers others.
    assert!(get_path(server.addr, "/fine").await.ends_with("fine"));
    server.stop().await;
}

#[tokio::test]
async fn a_connection_that_sends_nothing_is_closed_after_the_head_deadline() {
    let server = Server::start(limits(), Duration::ZERO).await;
    let started = Instant::now();
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    let took = closed_within(&mut stream, started, Duration::from_secs(5)).await;
    assert!(took >= HEAD - Duration::from_millis(50), "{took:?}");
    server.stop().await;
}

#[tokio::test]
async fn a_head_sent_in_pieces_within_the_deadline_is_served() {
    let server = Server::start(ample_head(), Duration::ZERO).await;
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    for piece in ["GET /fi", "ne HTTP/1.1\r\nHo", "st: test\r\n\r\n"] {
        stream.write_all(piece.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let answer = response(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    server.stop().await;
}

#[tokio::test]
async fn a_later_partial_head_on_a_kept_alive_connection_is_closed() {
    let server = Server::start(limits(), Duration::ZERO).await;
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    stream
        .write_all(b"GET /fine HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    assert!(response(&mut stream).await.starts_with("HTTP/1.1 200"));
    stream.write_all(b"GET /fine HTTP/1.1\r\nHo").await.unwrap();
    closed_within(&mut stream, Instant::now(), Duration::from_secs(5)).await;
    server.stop().await;
}

#[tokio::test]
async fn the_peer_address_reaches_the_router() {
    let server = Server::start(limits(), Duration::ZERO).await;
    assert!(get_path(server.addr, "/peer").await.ends_with("127.0.0.1"));
    server.stop().await;
}

#[tokio::test]
async fn connections_past_the_cap_wait_until_one_closes() {
    let server = Server::start(
        ServeLimits {
            max_connections: 1,
            ..ample_head()
        },
        Duration::ZERO,
    )
    .await;
    let mut first = TcpStream::connect(server.addr).await.unwrap();
    first
        .write_all(b"GET /fine HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    assert!(response(&mut first).await.starts_with("HTTP/1.1 200"));

    // The second connection is in the backlog: its request is not served
    // while the first stays open.
    let mut second = TcpStream::connect(server.addr).await.unwrap();
    second
        .write_all(b"GET /fine HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    let mut chunk = [0u8; 64];
    assert!(
        tokio::time::timeout(Duration::from_millis(150), second.read(&mut chunk))
            .await
            .is_err()
    );
    drop(first);
    let answer = tokio::time::timeout(Duration::from_secs(5), response(&mut second))
        .await
        .expect("served once the first connection closed");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    server.stop().await;
}

#[tokio::test]
async fn shutdown_lets_an_in_flight_request_finish_and_drains_work_alongside() {
    // The request and the drain take two seconds each: run together they end
    // well before the four they would take in turn.
    let server = Server::start(limits(), SLOW).await;
    let addr = server.addr;
    let request = tokio::spawn(async move { get_path(addr, "/slow").await });
    server.request_started.notified().await;
    let (shutdown, took) = server.stop().await;
    assert_eq!(shutdown, Shutdown::Drained);
    assert!(took < SLOW * 2 - Duration::from_millis(400), "{took:?}");
    assert!(request.await.unwrap().ends_with("slow"));
}

#[tokio::test]
async fn shutdown_ends_by_the_deadline_with_a_request_still_running() {
    let server = Server::start(
        ServeLimits {
            shutdown_timeout: Duration::from_millis(300),
            ..limits()
        },
        Duration::ZERO,
    )
    .await;
    let addr = server.addr;
    let _request = tokio::spawn(async move { get_path(addr, "/stuck").await });
    server.request_started.notified().await;
    let (shutdown, took) = server.stop().await;
    assert_eq!(shutdown, Shutdown::DeadlinePassed);
    assert!(took < PROMPT, "{took:?}");
}

#[tokio::test]
async fn shutdown_ends_by_the_deadline_when_the_drain_does_not() {
    let server = Server::start(
        ServeLimits {
            shutdown_timeout: Duration::from_millis(300),
            ..limits()
        },
        Duration::from_secs(30),
    )
    .await;
    let (shutdown, took) = server.stop().await;
    assert_eq!(shutdown, Shutdown::DeadlinePassed);
    assert!(took < PROMPT, "{took:?}");
}

#[tokio::test]
async fn an_idle_kept_alive_connection_does_not_hold_up_shutdown() {
    let server = Server::start(limits(), Duration::ZERO).await;
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    stream
        .write_all(b"GET /fine HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    assert!(response(&mut stream).await.starts_with("HTTP/1.1 200"));
    let (shutdown, took) = server.stop().await;
    assert_eq!(shutdown, Shutdown::Drained);
    assert!(took < PROMPT, "{took:?}");
}

#[tokio::test]
async fn an_idle_kept_alive_connection_is_closed_after_the_head_deadline() {
    let server = Server::start(limits(), Duration::ZERO).await;
    let started = Instant::now();
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    stream
        .write_all(b"GET /fine HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    assert!(response(&mut stream).await.starts_with("HTTP/1.1 200"));
    let took = closed_within(&mut stream, started, Duration::from_secs(5)).await;
    assert!(took >= HEAD - Duration::from_millis(50), "{took:?}");
    server.stop().await;
}
