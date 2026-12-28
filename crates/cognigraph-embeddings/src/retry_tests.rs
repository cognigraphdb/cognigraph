//! Provider retry: what is retried, how often, and how long it waits.
//! Every test talks to a local stub over real HTTP.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use super::*;
use crate::EmbeddingProvider;

/// One scripted answer. `delay` holds the answer back, for timeouts.
#[derive(Clone)]
pub(crate) struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: String,
    delay: Duration,
}

impl Reply {
    pub(crate) fn status(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: json!({"error": {"message": format!("status {status}")}}).to_string(),
            delay: Duration::ZERO,
        }
    }

    pub(crate) fn json(body: Value) -> Self {
        Self {
            body: body.to_string(),
            ..Self::status(200)
        }
    }

    /// Any body, sent as-is with the given status.
    pub(crate) fn body(status: u16, body: String) -> Self {
        Self {
            body,
            ..Self::status(status)
        }
    }

    pub(crate) fn json_status(status: u16, body: Value) -> Self {
        Self::body(status, body.to_string())
    }

    pub(crate) fn retry_after(mut self, value: &str) -> Self {
        self.headers.push(("Retry-After", value.to_string()));
        self
    }

    pub(crate) fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

/// A local HTTP server answering each request with the next reply (the
/// last one repeats). Returns its base URL and the request count.
pub(crate) async fn stub(replies: Vec<Reply>) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let index = seen.fetch_add(1, Ordering::SeqCst);
            let reply = replies[index.min(replies.len() - 1)].clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let mut length = 0;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body).await;
                tokio::time::sleep(reply.delay).await;
                let mut head = format!(
                    "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reply.body.len()
                );
                for (name, value) in &reply.headers {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                head.push_str("\r\n");
                let stream = reader.get_mut();
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(reply.body.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (base, count)
}

/// Fast backoff so the tests measure retry counts, not wall time.
pub(crate) fn quick() -> RetryPolicy {
    RetryPolicy {
        attempts: 3,
        base_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(20),
        max_retry_after: Duration::from_secs(5),
    }
}

fn openai_ok() -> Reply {
    Reply::json(json!({"data": [{"embedding": [0.5, 0.5]}]}))
}

fn openai(base: &str) -> crate::openai::OpenAiProvider {
    crate::openai::OpenAiProvider::new("synthetic-test-key".into(), Some(base.into()), None)
        .unwrap()
        .with_retry(quick())
}

#[tokio::test]
async fn a_throttled_call_succeeds_on_retry() {
    let (base, count) = stub(vec![Reply::status(429).retry_after("0"), openai_ok()]).await;
    let vectors = openai(&base).embed(&["a"]).await.unwrap();
    assert_eq!(vectors, vec![vec![0.5, 0.5]]);
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn every_transient_server_status_is_retried() {
    for status in [408, 429, 500, 502, 503, 504] {
        let (base, count) = stub(vec![Reply::status(status), openai_ok()]).await;
        openai(&base).embed(&["a"]).await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 2, "status {status}");
    }
}

#[tokio::test]
async fn retries_stop_after_the_attempt_limit() {
    let (base, count) = stub(vec![Reply::status(503)]).await;
    let error = openai(&base).embed(&["a"]).await.unwrap_err();
    assert!(error.to_string().contains("503"), "{error}");
    assert_eq!(count.load(Ordering::SeqCst), 3);

    // One attempt means no retry at all.
    let (base, count) = stub(vec![Reply::status(503)]).await;
    let provider = openai(&base).with_retry(RetryPolicy {
        attempts: 1,
        ..quick()
    });
    provider.embed(&["a"]).await.unwrap_err();
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn permanent_errors_are_not_retried() {
    for status in [400, 401, 403, 404, 422, 501] {
        let (base, count) = stub(vec![Reply::status(status), openai_ok()]).await;
        let error = openai(&base).embed(&["a"]).await.unwrap_err();
        assert!(error.to_string().contains(&status.to_string()), "{error}");
        assert_eq!(count.load(Ordering::SeqCst), 1, "status {status}");
    }
}

#[tokio::test]
async fn retry_after_is_waited_for() {
    let (base, count) = stub(vec![Reply::status(429).retry_after("1"), openai_ok()]).await;
    let started = Instant::now();
    openai(&base).embed(&["a"]).await.unwrap();
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_retry_after_beyond_the_limit_ends_the_retries() {
    let (base, count) = stub(vec![Reply::status(429).retry_after("3600"), openai_ok()]).await;
    let started = Instant::now();
    let error = openai(&base).embed(&["a"]).await.unwrap_err();
    assert!(error.to_string().contains("429"), "{error}");
    assert_eq!(count.load(Ordering::SeqCst), 1);
    // Nobody waited for the hour that the answer names.
    assert!(started.elapsed() < Duration::from_secs(600));
}

#[tokio::test]
async fn a_timed_out_call_is_retried() {
    let (base, count) = stub(vec![
        Reply::status(200).delayed(Duration::from_secs(60)),
        Reply::status(200),
    ])
    .await;
    // The second call has to be answered in this time.
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1_500))
        .build()
        .unwrap();
    let response = quick().send(|| client.get(&base)).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_refused_connection_is_retried_then_reported() {
    // Bind and drop: nothing listens on the port any more.
    let address = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let client = reqwest::Client::new();
    let started = Instant::now();
    let error = quick()
        .send(|| client.get(format!("http://{address}")))
        .await
        .unwrap_err();
    assert!(error.is_connect(), "{error}");
    // Two backoffs of at least half the 5 ms base were slept.
    assert!(started.elapsed() >= Duration::from_millis(5));
}

#[test]
fn retry_after_accepts_seconds_and_http_dates() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_445_412_480); // 2015-10-21 07:28:00
    assert_eq!(parse_retry_after("0", now), Some(Duration::ZERO));
    assert_eq!(parse_retry_after(" 7 ", now), Some(Duration::from_secs(7)));
    assert_eq!(
        parse_retry_after("Wed, 21 Oct 2015 07:28:30 GMT", now),
        Some(Duration::from_secs(30))
    );
    // A date already past means retry now.
    assert_eq!(
        parse_retry_after("Wed, 21 Oct 2015 07:00:00 GMT", now),
        Some(Duration::ZERO)
    );
    for garbage in ["", "-1", "1.5", "soon", "Wed, 99 Oct 2015 07:28:30 GMT"] {
        assert_eq!(parse_retry_after(garbage, now), None, "{garbage:?}");
    }
}

#[test]
fn backoff_doubles_with_jitter_and_stays_under_the_cap() {
    let policy = RetryPolicy {
        attempts: 10,
        base_delay: Duration::from_millis(100),
        max_delay: Duration::from_millis(1_000),
        max_retry_after: Duration::from_secs(30),
    };
    for (retry, full) in [
        (1, 100),
        (2, 200),
        (3, 400),
        (4, 800),
        (5, 1_000),
        (40, 1_000),
    ] {
        let full = Duration::from_millis(full);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..50 {
            let delay = policy.backoff(retry);
            assert!(
                delay >= full / 2 && delay <= full,
                "retry {retry}: {delay:?}"
            );
            seen.insert(delay);
        }
        assert!(seen.len() > 1, "retry {retry}: no jitter");
    }
}

#[test]
fn the_default_policy_is_bounded() {
    let policy = RetryPolicy::default();
    assert_eq!(policy.attempts, 3);
    assert!(policy.max_delay <= Duration::from_secs(10));
    assert!(policy.max_retry_after <= Duration::from_secs(60));
}
