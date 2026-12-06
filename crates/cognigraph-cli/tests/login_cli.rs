//! Through the real binary: `login USERNAME --tenant NAME` sends the tenant
//! with the credentials, so a name and password shared by accounts in two
//! tenants can sign in to either; without the flag no tenant is sent and the
//! server's answer asking for one is shown.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

type Received = Arc<Mutex<Vec<(String, Value)>>>;

const AMBIGUOUS: &str = "Authentication error: these credentials open accounts in more than one tenant; sign in with `tenant`";

/// Answer sign-in as a server holding `ann` in two tenants with one
/// password: with a tenant, a session in it; without, the 401 asking for one.
fn server() -> (String, Received) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let received: Received = Arc::default();
    let log = received.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut buffer = [0u8; 8192];
            let header_end = loop {
                if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at + 4;
                }
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            };
            let head = String::from_utf8_lossy(&request[..header_end]).to_lowercase();
            let length: usize = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map_or(0, |value| value.trim().parse().unwrap());
            while request.len() < header_end + length {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            let line = head.lines().next().unwrap_or_default().to_string();
            let body: Value =
                serde_json::from_slice(&request[header_end..header_end + length]).unwrap();
            log.lock().unwrap().push((line, body.clone()));
            let (status, reply) = match body.get("tenant").and_then(Value::as_str) {
                Some(tenant) => (
                    "200 OK",
                    json!({"token": format!("jwt-{tenant}"), "token_type": "Bearer",
                           "expires_in": 900, "role": "editor", "tenant": tenant}),
                ),
                None => (
                    "401 Unauthorized",
                    json!({"error": AMBIGUOUS, "code": "tenant_required"}),
                ),
            };
            let reply = reply.to_string();
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .as_bytes(),
            );
        }
    });
    (format!("http://{address}"), received)
}

fn login(url: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN")
        .env("COGNIGRAPH_PASSWORD", "shared-password")
        .args(["--url", url, "login"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

#[test]
fn the_tenant_flag_signs_in_to_each_of_two_same_name_accounts() {
    let (url, received) = server();
    for tenant in ["acme", "bravo"] {
        let output = login(&url, &["ann", "--tenant", tenant]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{stderr}");
        let printed: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(printed["tenant"], tenant);
        assert_eq!(printed["token"], format!("jwt-{tenant}"));
    }
    let received = received.lock().unwrap().clone();
    assert_eq!(
        received,
        ["acme", "bravo"].map(|tenant| (
            "post /api/auth/login http/1.1".to_string(),
            json!({"username": "ann", "password": "shared-password", "tenant": tenant}),
        ))
    );
}

#[test]
fn without_the_flag_no_tenant_is_sent_and_the_answer_asks_for_one() {
    let (url, received) = server();
    let output = login(&url, &["ann"]);
    assert_ne!(output.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("HTTP 401"), "{stderr}");
    assert!(stderr.contains("more than one tenant"), "{stderr}");
    assert!(stderr.contains("--tenant"), "{stderr}");
    let received = received.lock().unwrap().clone();
    assert_eq!(
        received,
        [(
            "post /api/auth/login http/1.1".to_string(),
            json!({"username": "ann", "password": "shared-password"}),
        )]
    );
}

#[test]
fn a_missing_empty_or_repeated_tenant_is_refused_before_any_request() {
    let (url, received) = server();
    for args in [
        vec!["ann", "--tenant"],
        vec!["ann", "--tenant", ""],
        vec!["ann", "--tenant", "acme", "--tenant", "bravo"],
        vec!["ann", "acme"],
    ] {
        let output = login(&url, &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
    assert!(received.lock().unwrap().is_empty());
}
