//! Through the real binary: `embed` reads a JSONL file line by line and sends
//! it as requests bounded in bytes and in items, so a file larger than the
//! route's body limit is stored; a file that does not parse sends nothing;
//! a failed request reports the lines already stored and where to resume.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

type Received = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

/// Answer embed requests as the server does, recording each request line
/// and body. The request numbered `fail_on` (1-based) is refused with 502.
fn server(fail_on: Option<usize>) -> (String, Received) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let received: Received = Arc::default();
    let log = received.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut buffer = [0u8; 65536];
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
            let body = request[header_end..header_end + length].to_vec();
            let number = {
                let mut log = log.lock().unwrap();
                log.push((line, body.clone()));
                log.len()
            };
            let (status, reply) = if Some(number) == fail_on {
                (
                    "502 Bad Gateway",
                    json!({"error": "Embedding error: provider unavailable"}),
                )
            } else {
                let body: Value = serde_json::from_slice(&body).unwrap();
                let items = body["items"].as_array().unwrap();
                let keys: Vec<Value> = items.iter().map(|item| item["_key"].clone()).collect();
                (
                    "200 OK",
                    json!({"stored": items.len(), "keys": keys, "model": "fake", "batches": 1}),
                )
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

fn embed(url: &str, file: &Path, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN")
        .args(["--url", url, "embed", "notes", file.to_str().unwrap()])
        .args(flags)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

fn item(n: usize, text_bytes: usize) -> Value {
    json!({"_key": format!("k{n:06}"), "text": "t".repeat(text_bytes)})
}

fn write_lines(path: &Path, items: &[Value]) {
    let mut text = String::new();
    for item in items {
        text.push_str(&item.to_string());
        text.push('\n');
    }
    std::fs::write(path, text).unwrap();
}

/// Every item received, in order, and each request's item count.
fn delivered(received: &[(String, Vec<u8>)]) -> (Vec<Value>, Vec<usize>) {
    let mut items = Vec::new();
    let mut counts = Vec::new();
    for (line, body) in received {
        assert_eq!(line, "post /api/documents/embed http/1.1");
        let body: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(body["collection"], "notes");
        let batch = body["items"].as_array().unwrap();
        counts.push(batch.len());
        items.extend(batch.iter().cloned());
    }
    (items, counts)
}

#[test]
fn a_file_larger_than_the_route_limit_is_stored_in_bounded_requests() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("chunks.jsonl");
    let items: Vec<Value> = (0..7_000).map(|n| item(n, 1_000)).collect();
    write_lines(&file, &items);
    assert!(std::fs::metadata(&file).unwrap().len() > 3 * 2 * 1024 * 1024);

    let (url, received) = server(None);
    let output = embed(&url, &file, &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    let received = received.lock().unwrap().clone();
    for (_, body) in &received {
        assert!(body.len() <= 1024 * 1024, "{} bytes", body.len());
    }
    let (sent, counts) = delivered(&received);
    assert_eq!(sent, items);
    assert!(counts.len() >= 7, "{counts:?}");

    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["stored"], 7_000);
    assert_eq!(result["requests"], counts.len());
    assert_eq!(result["first_line"], 1);
    assert_eq!(result["last_line"], 7_000);
    assert_eq!(result["keys"].as_array().unwrap().len(), 7_000);
}

/// The text length that makes one request of `items` exactly `bytes` long.
fn exact_fill(items: &[Value], bytes: usize) -> usize {
    let body = json!({"collection": "notes", "items": items});
    let length = serde_json::to_vec(&body).unwrap().len();
    let last = items.last().unwrap()["text"].as_str().unwrap().len();
    last + bytes - length
}

#[test]
fn a_file_just_within_one_request_is_one_request_and_one_byte_more_is_two() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("chunks.jsonl");
    let mut items: Vec<Value> = (0..5).map(|n| item(n, 500)).collect();
    let fill = exact_fill(&items, 4_096);
    items[4] = item(4, fill);
    write_lines(&file, &items);

    let (url, received) = server(None);
    let output = embed(&url, &file, &["--request-bytes", "4096"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let received = received.lock().unwrap().clone();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].1.len(), 4_096);
    assert_eq!(delivered(&received).0, items);

    items[4] = item(4, fill + 1);
    write_lines(&file, &items);
    let (url, received) = server(None);
    let output = embed(&url, &file, &["--request-bytes", "4096"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let received = received.lock().unwrap().clone();
    let (sent, counts) = delivered(&received);
    assert_eq!(counts, vec![4, 1]);
    assert_eq!(sent, items);
}

#[test]
fn requests_are_bounded_by_item_count_and_carry_the_options() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("chunks.jsonl");
    let items: Vec<Value> = (0..7).map(|n| item(n, 10)).collect();
    write_lines(&file, &items);

    let (url, received) = server(None);
    let output = embed(
        &url,
        &file,
        &[
            "--request-items",
            "3",
            "--text-field",
            "text",
            "--batch-size",
            "2",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let received = received.lock().unwrap().clone();
    let (sent, counts) = delivered(&received);
    assert_eq!(counts, vec![3, 3, 1]);
    assert_eq!(sent, items);
    for (_, body) in &received {
        let body: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(body["text_field"], "text");
        assert_eq!(body["batch_size"], 2);
    }
}

#[test]
fn an_empty_file_sends_nothing() {
    let temp = tempfile::tempdir().unwrap();
    for (name, text) in [("empty.jsonl", ""), ("blank.jsonl", "\n  \n\t\n")] {
        let file = temp.path().join(name);
        std::fs::write(&file, text).unwrap();
        let (url, received) = server(None);
        let output = embed(&url, &file, &[]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(received.lock().unwrap().is_empty());
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["stored"], 0);
        assert_eq!(result["requests"], 0);
    }
}

#[test]
fn a_failure_in_a_later_request_reports_the_lines_stored_and_resumes() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("chunks.jsonl");
    let items: Vec<Value> = (0..10).map(|n| item(n, 10)).collect();
    write_lines(&file, &items);

    let (url, received) = server(Some(3));
    let output = embed(&url, &file, &["--request-items", "3"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("request 3 (lines 7-9)"), "{stderr}");
    assert!(stderr.contains("provider unavailable"), "{stderr}");
    assert!(
        stderr.contains("lines 1-6 are stored (6 items)"),
        "{stderr}"
    );
    assert!(stderr.contains("--start-line 7"), "{stderr}");
    assert_eq!(received.lock().unwrap().len(), 3);

    let (url, received) = server(None);
    let output = embed(&url, &file, &["--request-items", "3", "--start-line", "7"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let received = received.lock().unwrap().clone();
    let (sent, counts) = delivered(&received);
    assert_eq!(counts, vec![3, 1]);
    assert_eq!(sent, items[6..]);
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["first_line"], 7);
    assert_eq!(result["last_line"], 10);
}

#[test]
fn a_failure_in_the_first_request_says_nothing_was_stored() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("chunks.jsonl");
    write_lines(&file, &[item(0, 10), item(1, 10)]);
    let (url, _) = server(Some(1));
    let output = embed(&url, &file, &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("nothing is stored"), "{stderr}");
    assert!(stderr.contains("--start-line 1"), "{stderr}");
}

#[test]
fn a_bad_line_or_an_item_over_the_request_bound_sends_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("chunks.jsonl");
    let good = item(0, 10).to_string();
    for (text, expected) in [
        // Physical line numbers: the blank line 2 is counted.
        (format!("{good}\n\n{good}\n{{not json\n{good}\n"), "line 4"),
        (format!("{good}\n[1,2]\n"), "line 2"),
        (format!("{good}\n{}\n", item(1, 5_000)), "line 2"),
    ] {
        std::fs::write(&file, text).unwrap();
        let (url, received) = server(None);
        // One item per request: a line checked only while sending would
        // already have sent the lines before it.
        let output = embed(
            &url,
            &file,
            &["--request-bytes", "4096", "--request-items", "1"],
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
        assert!(received.lock().unwrap().is_empty(), "{stderr}");
    }
    let output = embed("http://127.0.0.1:9", &file, &["--request-bytes", "4096"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--request-bytes"), "{stderr}");
}
