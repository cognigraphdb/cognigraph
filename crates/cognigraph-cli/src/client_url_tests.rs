//! The server URL: `--url`, then `COGNIGRAPH_URL`, then the local server on
//! `COGNIGRAPH_PORT` (3000 when unset), so a CLI beside the server, such as
//! the image health check, reaches the port the server listens on.

use super::*;

#[test]
fn the_flag_wins_over_both_variables() {
    let url = server_url(
        Some("http://db:9000".into()),
        Some("http://env:1"),
        Some("8080"),
    );
    assert_eq!(url.unwrap(), "http://db:9000");
}

#[test]
fn cognigraph_url_wins_over_the_port() {
    assert_eq!(
        server_url(None, Some("http://env:1"), Some("8080")).unwrap(),
        "http://env:1"
    );
}

#[test]
fn without_a_url_the_local_server_port_is_used() {
    assert_eq!(
        server_url(None, None, Some("8080")).unwrap(),
        "http://127.0.0.1:8080"
    );
    assert_eq!(
        server_url(None, Some(""), Some(" 8080 ")).unwrap(),
        "http://127.0.0.1:8080"
    );
}

#[test]
fn an_unset_or_empty_port_means_3000() {
    assert_eq!(
        server_url(None, None, None).unwrap(),
        "http://127.0.0.1:3000"
    );
    assert_eq!(
        server_url(None, None, Some("")).unwrap(),
        "http://127.0.0.1:3000"
    );
}

#[test]
fn a_port_the_cli_cannot_reach_is_refused_naming_the_variable() {
    for port in ["0", "65536", "http", "-1", "80.5"] {
        let error = server_url(None, None, Some(port)).unwrap_err();
        assert!(error.contains("COGNIGRAPH_PORT"), "{port}: {error}");
        assert!(error.contains("--url"), "{port}: {error}");
    }
}

#[test]
fn an_unusable_port_is_ignored_when_a_url_is_given() {
    assert_eq!(
        server_url(None, Some("http://env:1"), Some("http")).unwrap(),
        "http://env:1"
    );
    assert_eq!(
        server_url(Some("http://db:9000".into()), None, Some("http")).unwrap(),
        "http://db:9000"
    );
}
