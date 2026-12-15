//! Through the real binary: `import` sends a snapshot, from a file or from
//! standard input, as requests no larger than `--part-bytes`, which together
//! carry every document; a file that is not a snapshot sends nothing.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

type Received = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

/// Record the submitted body before optionally withholding or changing its reply.
fn server(fail_at: usize, reply: &'static str) -> (String, Received) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let received: Received = Arc::default();
    let log = received.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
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
            assert!(head.contains("content-type: application/json"), "{head}");
            let bytes = request[header_end..header_end + length].to_vec();
            let part: Value = serde_json::from_slice(&bytes).unwrap();
            let attempt = {
                let mut log = log.lock().unwrap();
                log.push((line, bytes));
                log.len()
            };
            let (status, body) = if attempt == fail_at {
                match reply {
                    "disconnect" => continue,
                    "server error" => (
                        "500 Internal Server Error",
                        "failed after commit".to_string(),
                    ),
                    "" => ("204 No Content", String::new()),
                    text => ("200 OK", text.to_string()),
                }
            } else {
                ("200 OK",json!({"status":"imported","collections":part["collections"].as_object().unwrap().len()}).to_string())
            };
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    (format!("http://{address}"), received)
}

fn snapshot() -> Value {
    let notes: Map<String, Value> = (0..30)
        .map(|i| {
            let key = format!("n{i:02}");
            (key.clone(), json!({"_key": key, "text": "t".repeat(80)}))
        })
        .collect();
    json!({"collections": {
        "notes": {"type": "document", "documents": notes},
        "_users": {"type": "document", "documents": {"admin": {"_key": "admin"}}}
    }})
}

fn import(url: &str, args: &[&str], stdin: Option<&[u8]>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN")
        .args(["--url", url, "import"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(stdin.unwrap_or_default()).unwrap();
    drop(input);
    child.wait_with_output().unwrap()
}

/// Merge the received bodies into one snapshot, as the additive import does.
fn merged(received: &[(String, Vec<u8>)]) -> Value {
    let mut collections = Map::new();
    for (_, body) in received {
        let body: Value = serde_json::from_slice(body).unwrap();
        for (name, entry) in body["collections"].as_object().unwrap() {
            let target = collections
                .entry(name.clone())
                .or_insert_with(|| json!({"type": entry["type"], "documents": {}}));
            for (key, doc) in entry["documents"].as_object().unwrap() {
                target["documents"][key] = doc.clone();
            }
        }
    }
    json!({ "collections": collections })
}

#[test]
fn a_file_and_standard_input_are_sent_in_parts_within_the_size() {
    let text = serde_json::to_vec(&snapshot()).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("snapshot.json");
    std::fs::write(&file, &text).unwrap();

    for from_stdin in [false, true] {
        let (url, received) = server(0, "");
        let output = if from_stdin {
            import(&url, &["--part-bytes", "1024"], Some(&text))
        } else {
            import(
                &url,
                &[file.to_str().unwrap(), "--part-bytes", "1024"],
                None,
            )
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{stderr}");
        let received = received.lock().unwrap().clone();
        assert!(received.len() > 2, "{} requests", received.len());
        for (line, body) in &received {
            assert_eq!(line, "post /api/admin/import http/1.1");
            assert!(body.len() <= 1024, "{} bytes", body.len());
        }
        assert_eq!(merged(&received), snapshot());
        let last: Value = serde_json::from_slice(&received.last().unwrap().1).unwrap();
        assert!(last["collections"].get("_users").is_some());

        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["status"], "imported");
        assert_eq!(result["collections"], 2);
        assert_eq!(result["requests"], received.len());
    }
}

#[test]
fn import_stops_at_the_first_unacknowledged_request() {
    let bytes = serde_json::to_vec(&snapshot()).unwrap();
    for reply in [
        "disconnect",
        "server error",
        "",
        "{",
        r#"{"status":"failed","collections":1}"#,
        r#"{"status":"imported"}"#,
        r#"{"status":"imported","collections":2}"#,
    ] {
        for attempt in [1, 2] {
            let (url, received) = server(attempt, reply);
            let output = import(&url, &["--part-bytes", "1024"], Some(&bytes));
            let message = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                output.status.code(),
                Some(1),
                "{reply} at {attempt}: {message}"
            );
            assert!(output.stdout.is_empty());
            let requests = received.lock().unwrap();
            assert_eq!(requests.len(), attempt, "{reply} at {attempt}");
            assert!(merged(&requests)["collections"]["notes"]["documents"]["n00"].is_object());
            assert!(message.contains(&format!("request {attempt}")), "{message}");
            assert!(
                message.contains(&format!("acknowledged: {}", attempt - 1)),
                "{message}"
            );
            assert!(
                message.contains("outcome is unknown") && message.contains("before retrying"),
                "{message}"
            );
            assert!(
                !message.contains("nothing was imported") && !message.contains("again is safe"),
                "{message}"
            );
        }
    }
}

#[test]
fn a_file_that_is_not_a_snapshot_sends_nothing() {
    let (url, received) = server(0, "");
    let output = import(&url, &[], Some(br#"{"collections": {"notes": "#));
    assert_ne!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a complete snapshot"));
    assert!(received.lock().unwrap().is_empty());
}
