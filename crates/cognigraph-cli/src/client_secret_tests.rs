//! Secrets entered by hand: a password typed at a terminal is not shown,
//! and a token can come from a file or standard input instead of the command
//! line.

use super::*;
use rustix::termios::{LocalModes, tcgetattr};
use std::io::{BufReader, Read, Write};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

/// A pseudo-terminal: the side a user types into, and the side the CLI reads.
fn terminal() -> (std::fs::File, std::fs::File) {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    let typing = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&typing).unwrap();
    unlockpt(&typing).unwrap();
    let name = ptsname(&typing, Vec::new()).unwrap();
    let reading = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();
    (std::fs::File::from(typing), reading)
}

#[test]
fn a_password_typed_at_a_terminal_is_not_echoed_and_echo_returns_after() {
    let (mut typing, reading) = terminal();
    let watch = reading.try_clone().unwrap();
    let reader = std::thread::spawn(move || {
        let tty = reading.try_clone().unwrap();
        read_secret_line(Some(tty.as_fd()), &mut BufReader::new(reading))
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while tcgetattr(&watch)
        .unwrap()
        .local_modes
        .contains(LocalModes::ECHO)
    {
        assert!(
            Instant::now() < deadline,
            "echo is still on while the password is read"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    typing.write_all(b"s3cret\n").unwrap();
    assert_eq!(reader.join().unwrap().unwrap(), "s3cret");
    assert!(
        tcgetattr(&watch)
            .unwrap()
            .local_modes
            .contains(LocalModes::ECHO),
        "echo is turned back on after the password"
    );
    // Echo is back, so this line comes back to the typing side; anything
    // echoed earlier arrives before it.
    typing.write_all(b"z\n").unwrap();
    let mut shown = Vec::new();
    let mut byte = [0u8; 1];
    while !shown.contains(&b'z') {
        typing.read_exact(&mut byte).unwrap();
        shown.push(byte[0]);
    }
    let shown = String::from_utf8_lossy(&shown);
    assert!(!shown.contains("s3cret"), "the terminal showed {shown:?}");
}

#[test]
fn a_piped_password_is_read_without_a_terminal() {
    let mut input = BufReader::new(&b"pw\r\nrest"[..]);
    assert_eq!(read_secret_line(None, &mut input).unwrap(), "pw");
    let mut empty = BufReader::new(&b"\n"[..]);
    assert!(read_secret_line(None, &mut empty).is_err());
}

fn token_file(content: &[u8]) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(content).unwrap();
    file
}

fn resolve(
    flag: Option<&str>,
    file: Option<&str>,
    env: Option<&str>,
    stdin: &[u8],
) -> Result<Option<String>, String> {
    resolve_token(
        flag.map(str::to_string),
        file,
        env.map(str::to_string),
        &mut &stdin[..],
    )
}

#[test]
fn the_flag_wins_then_the_file_then_the_environment() {
    let file = token_file(b"from-file\n");
    let path = file.path().to_str().unwrap();
    assert_eq!(
        resolve(Some("from-flag"), None, Some("from-env"), b"").unwrap(),
        Some("from-flag".into())
    );
    assert_eq!(
        resolve(None, Some(path), Some("from-env"), b"").unwrap(),
        Some("from-file".into())
    );
    assert_eq!(
        resolve(None, None, Some("from-env"), b"").unwrap(),
        Some("from-env".into())
    );
    assert_eq!(resolve(None, None, Some(""), b"").unwrap(), None);
    assert_eq!(resolve(None, None, None, b"").unwrap(), None);
}

#[test]
fn a_dash_reads_the_token_from_standard_input() {
    assert_eq!(
        resolve(None, Some("-"), Some("from-env"), b"piped\r\n").unwrap(),
        Some("piped".into())
    );
}

#[test]
fn a_token_file_must_hold_exactly_one_non_empty_line() {
    for content in [
        &b""[..],
        b"\n",
        b"   \n",
        b"one\ntwo\n",
        b"tab\tinside",
        b"\xff\xfe",
    ] {
        let file = token_file(content);
        let path = file.path().to_str().unwrap();
        let error = resolve(None, Some(path), None, b"").unwrap_err();
        assert!(error.contains("token"), "{content:?}: {error}");
    }
    let file = token_file(b"spaced  \n");
    let path = file.path().to_str().unwrap();
    assert_eq!(
        resolve(None, Some(path), None, b"").unwrap(),
        Some("spaced".into())
    );
}

#[test]
fn an_oversized_token_file_is_refused_without_reading_it_all() {
    let file = token_file(&vec![b'a'; TOKEN_FILE_LIMIT + 1]);
    let path = file.path().to_str().unwrap();
    let error = resolve(None, Some(path), None, b"").unwrap_err();
    assert!(error.contains("token"), "{error}");
    let file = token_file(&vec![b'a'; TOKEN_FILE_LIMIT]);
    let path = file.path().to_str().unwrap();
    assert!(resolve(None, Some(path), None, b"").is_ok());
}

#[test]
fn a_missing_token_file_names_the_path_and_not_a_secret() {
    let error = resolve(None, Some("/nonexistent/cg-token"), None, b"").unwrap_err();
    assert!(error.contains("/nonexistent/cg-token"), "{error}");
}

#[test]
fn the_token_flag_warning_names_the_safer_sources() {
    assert!(TOKEN_FLAG_WARNING.contains("COGNIGRAPH_TOKEN"));
    assert!(TOKEN_FLAG_WARNING.contains("--token-file"));
}
