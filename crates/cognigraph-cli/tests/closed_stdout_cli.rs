//! A reader that closes the pipe early, such as `head`, does not make a
//! command panic. The exit status says that the command itself completed.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};

/// Runs the command with a standard output nobody reads any more.
fn run(args: &[&str]) -> Output {
    with_pipes(args, true, false)
}

fn with_pipes(args: &[&str], close_out: bool, close_err: bool) -> Output {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let export = args.first() == Some(&"export");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0u8; 65536]);
            let body = if export {
                r#"{"collections":{"a":{"type":"document","documents":{}}}}"#
            } else {
                r#"{"_key":"a"}"#
            };
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .env_remove("COGNIGRAPH_TOKEN")
        .env_remove("COGNIGRAPH_PASSWORD")
        .stdin(Stdio::null())
        .env("COGNIGRAPH_URL", url)
        .args(args)
        .stdout(if close_out {
            Stdio::from(writer.try_clone().unwrap())
        } else {
            Stdio::piped()
        })
        .stderr(if close_err {
            Stdio::from(writer)
        } else {
            Stdio::piped()
        })
        .output()
        .unwrap()
}

#[test]
fn a_closed_stdout_is_reported_and_never_a_panic() {
    for args in [
        &["doc", "get", "notes", "a"][..],
        &["doc", "put", "notes", r#"{"_key":"a"}"#],
        &["--help"],
    ] {
        let output = run(args);
        let message = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(7), "{args:?}: {message}");
        assert!(!message.contains("panicked"), "{args:?}: {message}");
        assert!(message.contains("the command completed"), "{message}");
        assert!(message.contains("standard output"), "{args:?}: {message}");
    }
}

#[test]
fn a_closed_snapshot_destination_fails_the_export() {
    let output = run(&["export"]);
    let message = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{message}");
    assert!(message.contains("write snapshot to stdout"), "{message}");
}

#[test]
fn export_survives_a_closed_diagnostic_pipe() {
    for close_out in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("export.json");
        let file = with_pipes(
            &["export", "--out", dest.to_str().unwrap()],
            close_out,
            true,
        );
        assert_eq!(file.status.code(), Some(0));
        let snapshot = br#"{"collections":{"a":{"type":"document","documents":{}}}}"#;
        assert_eq!(std::fs::read(dest).unwrap(), snapshot);
        let stream = with_pipes(&["export"], close_out, true);
        assert_eq!(stream.status.code(), Some(if close_out { 1 } else { 0 }));
        if !close_out {
            assert_eq!(stream.stdout, snapshot);
        }
    }
    assert_eq!(with_pipes(&["--help"], true, true).status.code(), Some(7));
    assert_eq!(
        with_pipes(&["doc", "get", "notes", "a"], true, true)
            .status
            .code(),
        Some(7)
    );
}

#[test]
fn a_closed_prompt_does_not_change_the_empty_input_error() {
    assert_eq!(
        with_pipes(&["login", "test"], false, true).status.code(),
        Some(1)
    );
}
