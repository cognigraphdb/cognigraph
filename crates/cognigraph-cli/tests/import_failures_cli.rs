//! Through the real binary: what `import` says about a request that failed
//! is what is known about it. A request the server refused before storing
//! anything is not reported like one whose reply was lost. A local failure
//! names the file or the directory it happened in.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

const NOT_APPLIED: &str = "This request was not applied.";
const UNKNOWN: &str = "Its outcome is unknown.";
const COMMUNITY_ONLY: &str = "A Community server did not apply this request";

/// Acknowledges requests before `fail_at` and answers that one with
/// `status`, or closes the connection without a reply if it is empty.
fn server(fail_at: usize, status: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for (index, stream) in listener.incoming().enumerate() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let end = request.windows(4).position(|w| w == b"\r\n\r\n");
                let wanted = end.map(|at| {
                    let head = String::from_utf8_lossy(&request[..at]).to_lowercase();
                    let length = head.lines().find_map(|l| l.strip_prefix("content-length:"));
                    at + 4 + length.map_or(0, |v| v.trim().parse::<usize>().unwrap())
                });
                if wanted.is_some_and(|wanted| request.len() >= wanted) {
                    break;
                }
                let read = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..read]);
            }
            let (status, body) = if index + 1 < fail_at {
                ("200 OK", r#"{"status":"imported","collections":1}"#)
            } else if index >= fail_at && status.starts_with('3') {
                ("403 Forbidden", r#"{"error":"receipt unavailable"}"#)
            } else if status.is_empty() {
                continue;
            } else {
                (status, r#"{"error":"synthetic"}"#)
            };
            let length = body.len();
            let head = "Content-Type: application/json\r\nConnection: close";
            let reply = format!("HTTP/1.1 {status}\r\n{head}\r\nContent-Length: {length}\r\n\r\n");
            let _ = stream.write_all(format!("{reply}{body}").as_bytes());
        }
    });
    format!("http://{address}")
}

fn import(url: &str, file: &Path, temporary: Option<&Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cognigraph"));
    command
        .env_remove("COGNIGRAPH_TOKEN")
        .env("COGNIGRAPH_URL", url)
        .args(["import", "--part-bytes", "1024"])
        .arg(file);
    if let Some(directory) = temporary {
        command.env("TMPDIR", directory);
    }
    command.output().unwrap()
}

fn failure(output: &Output) -> String {
    let message = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(1), "{message}");
    assert!(output.stdout.is_empty());
    message
}

/// Two requests: each collection fills more than half of one.
fn snapshot(directory: &Path) -> std::path::PathBuf {
    let collection = |text: &str| serde_json::json!({"type": "document", "documents": {"a": {"text": text.repeat(700)}}});
    let path = directory.join("snapshot.json");
    let both = serde_json::json!({"collections": {"one": collection("x"), "two": collection("y")}});
    std::fs::write(&path, both.to_string()).unwrap();
    path
}

#[test]
fn each_failure_says_what_is_known_about_the_request() {
    let temp = tempfile::tempdir().unwrap();
    let file = snapshot(temp.path());
    for (status, expected) in [
        ("400 Bad Request", NOT_APPLIED),
        ("401 Unauthorized", NOT_APPLIED),
        ("403 Forbidden", NOT_APPLIED),
        ("413 Payload Too Large", NOT_APPLIED),
        ("409 Conflict", COMMUNITY_ONLY),
        ("404 Not Found", UNKNOWN),
        ("500 Internal Server Error", UNKNOWN),
        ("503 Service Unavailable", UNKNOWN),
        ("204 No Content", UNKNOWN),
        ("", UNKNOWN),
    ] {
        for fail_at in [1, 2] {
            let message = failure(&import(&server(fail_at, status), &file, None));
            for outcome in [NOT_APPLIED, COMMUNITY_ONLY, UNKNOWN] {
                assert_eq!(
                    message.contains(outcome),
                    outcome == expected,
                    "{status}: {message}"
                );
            }
            let acknowledged = format!("Requests acknowledged: {}.", fail_at - 1);
            assert!(message.contains(&acknowledged), "{status}: {message}");
            let nothing = expected == NOT_APPLIED && fail_at == 1;
            assert_eq!(
                message.contains("Nothing was imported."),
                nothing,
                "{status}: {message}"
            );
        }
    }
}

#[test]
fn a_refused_connection_imported_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let file = snapshot(temp.path());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let message = failure(&import(&url, &file, None));
    assert!(message.contains(NOT_APPLIED), "{message}");
    assert!(message.contains("Nothing was imported."), "{message}");
}

#[test]
fn a_local_failure_names_the_file_or_the_temporary_directory() {
    let temp = tempfile::tempdir().unwrap();
    let file = snapshot(temp.path());
    let missing = temp.path().join("nope.json");
    let directory = temp.path().join("no-such-directory");
    let url = "http://127.0.0.1:9";
    for input in [missing.as_path(), temp.path()] {
        let message = failure(&import(url, input, None));
        let named = format!("read {}: ", input.display());
        assert!(message.contains(&named), "{message}");
        assert!(!message.contains("TMPDIR"), "{message}");
    }
    let message = failure(&import(url, &file, Some(&directory)));
    let named = format!("temporary directory {}", directory.display());
    assert!(message.contains(&named), "{message}");
    assert!(message.contains("TMPDIR"), "{message}");
    assert!(!message.contains("snapshot.json"), "{message}");
}

#[test]
fn an_import_redirect_cannot_turn_a_receipt_failure_into_a_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let file = snapshot(temp.path());
    for code in ["303 See Other", "307 Temporary Redirect"] {
        for at in [1, 2] {
            let response = match code {
                "303 See Other" => "303 See Other\r\nLocation: /receipt",
                _ => "307 Temporary Redirect\r\nLocation: /receipt",
            };
            let message = failure(&import(&server(at, response), &file, None));
            assert!(
                message.contains(code) && message.contains(UNKNOWN),
                "{message}"
            );
            assert!(message.contains(&format!("Requests acknowledged: {}.", at - 1)));
            assert!(!message.contains(NOT_APPLIED));
        }
    }
}
