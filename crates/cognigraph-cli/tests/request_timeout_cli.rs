//! Through the real binary: a server that takes longer than thirty seconds
//! to answer must not fail the command by default, and an explicit request
//! timeout, from the flag or the environment, must still end a stalled
//! request.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long the slow server waits for the rest of a request.
const SERVER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Answer every request with `{"status":"ok"}`, holding the first answer
/// back for `first_delay` and the rest for none. Each connection gets its own
/// thread, so one that stalls cannot keep the next from being accepted.
fn slow_server(first_delay: Duration) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut delay = Some(first_delay);
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let delay = delay.take().unwrap_or_default();
            std::thread::spawn(move || answer(stream, delay));
        }
    });
    format!("http://{address}")
}

/// Read one request and answer it after `delay`. A request that has not ended
/// within `SERVER_READ_TIMEOUT` is dropped unanswered, so a stalled connection
/// ends this thread's wait instead of holding it forever.
fn answer(mut stream: TcpStream, delay: Duration) {
    if stream.set_read_timeout(Some(SERVER_READ_TIMEOUT)).is_err() {
        return;
    }
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => request.extend_from_slice(&buffer[..read]),
        }
    }
    std::thread::sleep(delay);
    let body = r#"{"status":"ok"}"#;
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
    let _ = stream.flush();
}

/// How long any one CLI run may take before the test gives up on it. Well
/// above the slowest answer a test waits for (31 s), so it only ends a hang.
const RUN_BOUND: Duration = Duration::from_secs(120);

fn health(url: &str, flags: &[&str], timeout_env: Option<&str>) -> Output {
    health_within(url, flags, timeout_env, RUN_BOUND).unwrap_or_else(|stalled| panic!("{stalled}"))
}

/// Run `cognigraph health` and wait at most `bound` for it. A run that outlives
/// the bound is killed and reported, so a stalled request fails the test
/// instead of hanging the whole test run.
fn health_within(
    url: &str,
    flags: &[&str],
    timeout_env: Option<&str>,
    bound: Duration,
) -> Result<Output, String> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cognigraph"));
    command
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN")
        .env_remove("COGNIGRAPH_CLI_TIMEOUT_SECS");
    if let Some(value) = timeout_env {
        command.env("COGNIGRAPH_CLI_TIMEOUT_SECS", value);
    }
    let mut child = command
        .args(["--url", url])
        .args(flags)
        .arg("health")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            return Ok(Output {
                status,
                stdout: stdout.join().unwrap(),
                stderr: stderr.join().unwrap(),
            });
        }
        if started.elapsed() >= bound {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "`cognigraph health` did not finish within {} s; it was killed",
                bound.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Read a child's pipe to its end on another thread, so a full pipe cannot
/// stall the child while the test waits on it.
fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

#[test]
fn a_response_slower_than_thirty_seconds_still_succeeds_by_default() {
    let url = slow_server(Duration::from_secs(31));
    let started = Instant::now();
    let output = health(&url, &[], None);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(started.elapsed() >= Duration::from_secs(31));
    let printed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(printed["health"]["status"], "ok");
}

#[test]
fn the_timeout_flag_ends_a_stalled_request() {
    // The stall is far longer than the limit, so a slow first start of the
    // binary cannot be mistaken for the limit failing to apply.
    let url = slow_server(Duration::from_secs(30));
    let started = Instant::now();
    let output = health(&url, &["--timeout", "1"], None);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_ne!(output.status.code(), Some(0), "a stalled request must fail");
    assert!(stderr.contains("timed out"), "{stderr}");
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn the_timeout_environment_variable_ends_a_stalled_request() {
    // The stall is far longer than the limit, so a slow first start of the
    // binary cannot be mistaken for the limit failing to apply.
    let url = slow_server(Duration::from_secs(30));
    let started = Instant::now();
    let output = health(&url, &[], Some("1"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_ne!(output.status.code(), Some(0), "a stalled request must fail");
    assert!(stderr.contains("timed out"), "{stderr}");
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn the_flag_overrides_the_environment_variable() {
    let url = slow_server(Duration::from_secs(2));
    let output = health(&url, &["--timeout", "0"], Some("1"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
}

#[test]
fn an_unreadable_timeout_environment_variable_is_refused_before_any_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let output = health(&url, &[], Some("soon"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("COGNIGRAPH_CLI_TIMEOUT_SECS"), "{stderr}");
    assert!(
        listener.accept().is_err(),
        "no request may reach the server"
    );
}

#[test]
fn a_run_that_outlives_its_bound_is_killed_and_fails() {
    // A server that accepts and never answers, with no CLI timeout: only the
    // test's own bound can end this run.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            held.push(stream);
        }
    });
    let started = Instant::now();
    let stalled = health_within(&url, &[], None, Duration::from_secs(3)).unwrap_err();
    assert!(stalled.contains("did not finish within 3 s"), "{stalled}");
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[test]
fn the_slow_server_drops_a_request_that_never_ends() {
    let url = slow_server(Duration::ZERO);
    let mut stream = TcpStream::connect(url.trim_start_matches("http://")).unwrap();
    stream.write_all(b"GET /health HTTP/1.1\r\n").unwrap();
    stream
        .set_read_timeout(Some(SERVER_READ_TIMEOUT + Duration::from_secs(10)))
        .unwrap();
    let started = Instant::now();
    let mut answer = Vec::new();
    let read = stream.read_to_end(&mut answer);
    assert!(
        read.is_ok(),
        "the server must close the stalled connection: {read:?}"
    );
    assert!(answer.is_empty(), "an unfinished request gets no answer");
    assert!(started.elapsed() < SERVER_READ_TIMEOUT + Duration::from_secs(5));
}
