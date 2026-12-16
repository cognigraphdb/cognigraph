//! A reader that closes the pipe early, such as `head`, does not make a
//! command panic. The exit status says that the command itself completed.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};

/// Runs the command with a standard output nobody reads any more.
fn run(args: &[&str]) -> Output {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0u8; 65536]);
            let body = r#"{"_key":"a"}"#;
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
        .env("COGNIGRAPH_URL", url)
        .args(args)
        .stdout(writer)
        .stderr(Stdio::piped())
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
