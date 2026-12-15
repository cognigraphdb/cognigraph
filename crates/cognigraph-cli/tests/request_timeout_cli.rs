//! Through the real binary: a server that takes longer than thirty seconds
//! to answer must not fail the command by default, and an explicit request
//! timeout, from the flag or the environment, must still end a stalled
//! request.
//!
//! The tests of this file start processes at the same time. On macOS a
//! descriptor is made first and marked as not inheritable in a second step, so
//! a process started in between keeps a copy of another test's pipe or
//! connection until it ends. No wait here depends on the last copy being
//! closed: a run's output goes to files and its end is the process's exit, and
//! the server shuts a connection down instead of only dropping it.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Command, Output, Stdio};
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

/// Serve one connection and end it, also for a process that holds a copy of it.
/// Only the write side is shut down: that is what tells the client, and macOS
/// refuses to shut down both when the client has already closed its own.
fn answer(mut stream: TcpStream, delay: Duration) {
    answer_request(&mut stream, delay);
    let _ = stream.shutdown(Shutdown::Write);
}

/// Read one request and answer it after `delay`. A request that has not ended
/// within `SERVER_READ_TIMEOUT` is dropped unanswered, so a stalled connection
/// ends this thread's wait instead of holding it forever.
fn answer_request(stream: &mut TcpStream, delay: Duration) {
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

/// Run `cognigraph health` and wait at most `bound` for it.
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
    command.args(["--url", url]).args(flags).arg("health");
    run_within(&mut command, bound)
}

/// Run a command and wait at most `bound` for it. A run that outlives the bound
/// is killed and reported, so a stalled request fails the test instead of
/// hanging the whole test run.
fn run_within(command: &mut Command, bound: Duration) -> Result<Output, String> {
    let stdout = tempfile::tempfile().unwrap();
    let stderr = tempfile::tempfile().unwrap();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            return Ok(Output {
                status,
                stdout: written(stdout),
                stderr: written(stderr),
            });
        }
        if started.elapsed() >= bound {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "the command did not finish within {} s; it was killed",
                bound.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What a finished process wrote to its output file.
fn written(mut file: File) -> Vec<u8> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0)).unwrap();
    file.read_to_end(&mut bytes).unwrap();
    bytes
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

/// A process started by another test can inherit the descriptors this one is
/// about to hand to the CLI. Here a process left behind holds them on purpose.
#[cfg(unix)]
#[test]
fn a_process_that_keeps_the_output_open_does_not_delay_the_result() {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "sleep 30 & echo $!; echo problem >&2; exit 3"]);
    let started = Instant::now();
    let output = run_within(&mut command, RUN_BOUND).unwrap();
    let waited = started.elapsed();
    let left_behind = String::from_utf8(output.stdout).unwrap();
    let ended = Command::new("/bin/kill").arg(left_behind.trim()).status();
    assert!(waited < Duration::from_secs(20), "waited {waited:?}");
    assert!(ended.unwrap().success(), "the process was still running");
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(output.stderr, b"problem\n");
}

/// The same for a connection: another holder of the server's end must not keep
/// it open once the server is done with it, answered or not.
#[test]
fn a_connection_held_elsewhere_ends_when_the_server_is_done() {
    for (request, answered) in [("GET / HTTP/1.1\r\n\r\n", true), ("", false)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (server_end, _) = listener.accept().unwrap();
        let held = server_end.try_clone().unwrap();
        client.write_all(request.as_bytes()).unwrap();
        if !answered {
            client.shutdown(Shutdown::Write).unwrap();
        }
        answer(server_end, Duration::ZERO);
        let mut received = Vec::new();
        let read = client.read_to_end(&mut received);
        assert!(read.is_ok(), "{request:?}: still open: {read:?}");
        assert_eq!(!received.is_empty(), answered, "{request:?}");
        drop(held);
    }
}
