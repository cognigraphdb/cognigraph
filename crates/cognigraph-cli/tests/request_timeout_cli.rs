//! Through the real binary: a server that takes longer than thirty seconds
//! to answer must not fail the command by default, and an explicit request
//! timeout, from the flag or the environment, must still end a stalled
//! request.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Answer every request with `{"status":"ok"}`, holding the first answer
/// back for `first_delay` and the rest for none.
fn slow_server(first_delay: Duration) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut delay = Some(first_delay);
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            if let Some(delay) = delay.take() {
                std::thread::sleep(delay);
            }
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
    });
    format!("http://{address}")
}

fn health(url: &str, flags: &[&str], timeout_env: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cognigraph"));
    command
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN")
        .env_remove("COGNIGRAPH_CLI_TIMEOUT_SECS");
    if let Some(value) = timeout_env {
        command.env("COGNIGRAPH_CLI_TIMEOUT_SECS", value);
    }
    command
        .args(["--url", url])
        .args(flags)
        .arg("health")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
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
