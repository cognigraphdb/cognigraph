//! Through the real binary: `job archive --reason --dry-run`, a reason that
//! expanded to nothing, is a usage error and sends no request; with a real
//! reason the switch sends a preview in either order.
#![cfg(feature = "enterprise")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<String>>>;

/// Answer every request with an empty page and keep each request's text.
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
            while !complete(&request) {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            log.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&request).into_owned());
            let body = r#"{"archived":0,"dry_run":true}"#;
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

fn complete(request: &[u8]) -> bool {
    let text = String::from_utf8_lossy(request);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    body.len() >= length
}

fn archive(url: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .args(["--url", url, "job", "archive"])
        .args(args)
        .env_remove("COGNIGRAPH_TOKEN")
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_CLI_TIMEOUT_SECS")
        .current_dir(std::env::temp_dir())
        .output()
        .unwrap()
}

#[test]
fn a_missing_reason_before_the_preview_switch_sends_nothing() {
    let (url, seen) = server();
    for args in [
        &["--reason", "--dry-run"][..],
        &["--cursor", "--dry-run"],
        &["--token", "--dry-run"],
    ] {
        let out = archive(&url, args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains("requires a value"), "{args:?}: {stderr}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
    assert!(seen.lock().unwrap().is_empty(), "{:?}", seen.lock());
}

#[test]
fn a_real_reason_sends_a_preview_in_either_order() {
    let (url, seen) = server();
    for args in [
        &["--reason", "retention policy", "--dry-run"][..],
        &["--dry-run", "--reason", "retention policy"],
    ] {
        let out = archive(&url, args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let requests: Vec<String> = seen.lock().unwrap().drain(..).collect();
        let [request] = &requests[..] else {
            panic!("{requests:?}")
        };
        assert!(
            request.starts_with("POST /api/admin/jobs/archive "),
            "{request}"
        );
        let (_, body) = request.split_once("\r\n\r\n").unwrap();
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["dry_run"], true, "{body}");
        assert_eq!(body["reason"], "retention policy", "{body}");
    }
}
