//! Through the real binary: `lua` sends a script from a file or from standard
//! input, prints what it returned and fails when the script does.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};

use serde_json::{Value, json};

/// Answers one request and hands on its first line and its body.
fn server(status: &'static str, answer: Value) -> (String, Receiver<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (tell, seen) = channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (mut request, mut buffer) = (Vec::new(), [0u8; 4096]);
        let (head, body) = loop {
            let read = stream.read(&mut buffer).unwrap();
            request.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&request).to_string();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length = head.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                });
                if body.len() >= length.unwrap_or(0) {
                    break (head.to_string(), body.to_string());
                }
            }
        };
        let answer = answer.to_string();
        let head_line = head.lines().next().unwrap().to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{answer}",
            answer.len()
        );
        let _ = tell.send((head_line, serde_json::from_str(&body).unwrap()));
    });
    (format!("http://{address}"), seen)
}

fn lua(url: &str, words: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .args(["--url", url, "lua"])
        .args(words)
        .env_remove("COGNIGRAPH_TOKEN")
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_CLI_TIMEOUT_SECS")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().unwrap()
}

fn file(text: &str) -> (tempfile::NamedTempFile, String) {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(text.as_bytes()).unwrap();
    let path = file.path().to_str().unwrap().to_string();
    (file, path)
}

#[test]
fn a_script_file_is_run_with_its_parameters() {
    let (url, seen) = server("200 OK", json!({ "result": { "n": 5 } }));
    let (_kept, path) = file("return params\n");
    let out = lua(
        &url,
        &["--param", "n=5", "--param", "cat=research", &path],
        "",
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed, json!({ "n": 5 }));
    let (line, body) = seen.recv().unwrap();
    assert_eq!(line, "POST /api/lua/execute HTTP/1.1");
    assert_eq!(
        body,
        json!({ "script": "return params\n", "params": { "n": 5, "cat": "research" } })
    );
}

#[test]
fn a_script_comes_from_standard_input_too() {
    let (url, seen) = server("200 OK", json!({ "result": null }));
    let (_kept, params) = file(r#"[1, {"a": null}]"#);
    let out = lua(
        &url,
        &["--params", &format!("@{params}"), "-"],
        "return nil",
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "null\n");
    let (_, body) = seen.recv().unwrap();
    assert_eq!(
        body,
        json!({ "script": "return nil", "params": [1, { "a": null }] })
    );
}

#[test]
fn a_failed_script_fails_the_command_and_names_its_line() {
    let (url, _seen) = server(
        "404 Not Found",
        json!({
            "error": "graph.update_document: Document not found: c/a",
            "code": "document_not_found",
            "line": 7,
            "traceback": "script:7: in local 'save'\nscript:12: in main chunk",
        }),
    );
    let out = lua(&url, &["-"], "save()");
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr,
        "error: HTTP 404 Not Found: graph.update_document: Document not found: c/a (line 7)\n  \
         script:7: in local 'save'\n  script:12: in main chunk\n"
    );
}

#[test]
fn nothing_is_sent_for_a_script_or_parameters_that_cannot_be_read() {
    let nowhere = "http://127.0.0.1:9";
    let (_kept, path) = file("return 1");
    let cases = [
        (vec!["/no/such/file.lua"], 1, "read /no/such/file.lua"),
        (vec!["--params", "{", &path], 1, "--params is not JSON"),
        (
            vec!["--params", "@/no/such.json", &path],
            1,
            "read /no/such.json",
        ),
        (vec![], 2, "a script file is required"),
    ];
    for (words, code, message) in cases {
        let out = lua(nowhere, &words, "");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(code), "{words:?}: {stderr}");
        assert!(stderr.contains(message), "{words:?}: {stderr}");
    }
}

/// Both would read standard input.
#[test]
fn the_token_cannot_come_from_the_same_input_as_the_script() {
    let out = lua("http://127.0.0.1:9", &["-", "--token-file", "-"], "x");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("--token-file -"), "{stderr}");
}
