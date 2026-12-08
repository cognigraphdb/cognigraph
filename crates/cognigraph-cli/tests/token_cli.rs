//! Through the real binary: the bearer token can come from a file or from
//! standard input, so it never has to appear in the process list, and
//! passing it with `--token` still works but prints a warning.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<Option<String>>>>;

/// Answer every request with `{"status":"ok"}` and keep each request's
/// Authorization header.
fn server() -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            let text = String::from_utf8_lossy(&request).to_string();
            let authorization = text.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("authorization")
                    .then(|| value.trim().to_string())
            });
            log.lock().unwrap().push(authorization);
            let body = r#"{"status":"ok"}"#;
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    (format!("http://{address}"), seen)
}

fn health(url: &str, flags: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .args(["--url", url])
        .args(flags)
        .arg("health")
        .env_remove("COGNIGRAPH_TOKEN")
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_CLI_TIMEOUT_SECS")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

fn bearers(seen: &Seen) -> Vec<Option<String>> {
    seen.lock().unwrap().drain(..).collect()
}

#[test]
fn a_token_file_is_sent_as_the_bearer_without_a_warning() {
    let (url, seen) = server();
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(b"file-token\n").unwrap();
    let out = health(&url, &["--token-file", file.path().to_str().unwrap()], b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
    let sent = bearers(&seen);
    assert!(!sent.is_empty());
    assert!(
        sent.iter()
            .all(|value| value.as_deref() == Some("Bearer file-token")),
        "{sent:?}"
    );
}

#[test]
fn a_dash_reads_the_token_from_standard_input() {
    let (url, seen) = server();
    let out = health(&url, &["--token-file", "-"], b"piped-token\n");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        bearers(&seen)
            .iter()
            .all(|value| value.as_deref() == Some("Bearer piped-token"))
    );
}

#[test]
fn the_token_flag_still_works_and_warns() {
    let (url, seen) = server();
    let out = health(&url, &["--token", "flag-token"], b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("warning: --token"), "{stderr}");
    assert!(!stderr.contains("flag-token"), "{stderr}");
    assert!(
        bearers(&seen)
            .iter()
            .all(|value| value.as_deref() == Some("Bearer flag-token"))
    );
}

#[test]
fn an_unusable_token_file_is_a_usage_error_that_sends_nothing() {
    let (url, seen) = server();
    let out = health(&url, &["--token-file", "/nonexistent/cg-token"], b"");
    assert_eq!(out.status.code(), Some(2));
    assert!(bearers(&seen).is_empty());
}
