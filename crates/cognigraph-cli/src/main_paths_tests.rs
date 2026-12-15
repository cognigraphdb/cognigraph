//! Every identifier a command puts in a request path or query is sent as
//! data: a key containing `?`, `#`, `%`, `/` or a space reaches the resource
//! it names and no other, and a key the URL rules would drop or merge (`.`,
//! `..`, empty) is refused before anything is sent.

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// A key with every character the ticket names.
const KEY: &str = "a?b#c%41/d e";
/// The same key as one encoded path segment or query value.
const ENCODED: &str = "a%3Fb%23c%2541%2Fd%20e";

/// Record `METHOD target` of every request and answer `[]` to the user
/// listing (so user names resolve to themselves) and `{}` to anything else.
fn recording_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let mut length = 0usize;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; length];
            let _ = reader.read_exact(&mut body);
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_string();
            let target = parts.next().unwrap_or_default().to_string();
            let answer = if method == "GET" && target == "/api/users" {
                "[]"
            } else {
                "{}"
            };
            record.lock().unwrap().push(format!("{method} {target}"));
            let mut stream = reader.into_inner();
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .as_bytes(),
            );
        }
    });
    (format!("http://{address}"), seen)
}

/// Run one command line against the recording server and return the
/// requests it sent, without the user listing used to resolve names.
fn requests(argv: &[&str]) -> Vec<String> {
    let (url, seen) = recording_server();
    let api = Api::new(url, None, Some(std::time::Duration::from_secs(10)));
    let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    let invocation = parse(&argv).unwrap();
    let _ = run(&api, invocation.command);
    let seen = seen.lock().unwrap().clone();
    seen.into_iter()
        .filter(|request| request != "GET /api/users")
        .collect()
}

fn sent(argv: &[&str], expected: &str) {
    let requests = requests(argv);
    assert_eq!(
        requests.first().map(String::as_str),
        Some(expected),
        "{argv:?} sent {requests:?}"
    );
}

#[test]
fn document_commands_send_the_key_as_one_segment() {
    sent(
        &["doc", "get", "notes", KEY],
        &format!("GET /api/documents/notes/{ENCODED}"),
    );
    sent(
        &["doc", "delete", "notes", KEY],
        &format!("DELETE /api/documents/notes/{ENCODED}"),
    );
    sent(
        &["doc", "get", KEY, "k"],
        &format!("GET /api/documents/{ENCODED}/k"),
    );
}

#[test]
fn document_listing_sends_the_collection_as_one_query_value() {
    sent(
        &["doc", "list", KEY, "--limit", "5", "--offset", "2"],
        &format!("GET /api/documents?collection={ENCODED}&limit=5&offset=2"),
    );
}

#[test]
fn index_commands_send_collection_and_name_as_segments() {
    sent(
        &["index", "list", KEY],
        &format!("GET /api/collections/{ENCODED}/indexes"),
    );
    sent(
        &["index", "ensure", KEY, "title"],
        &format!("POST /api/collections/{ENCODED}/indexes"),
    );
    sent(
        &["index", "drop", "users", KEY],
        &format!("DELETE /api/collections/users/indexes/{ENCODED}"),
    );
}

#[cfg(feature = "enterprise")]
#[test]
fn pending_limit_still_requires_the_list_envelope() {
    for limit in [None, Some(1)] {
        let (url, _) = recording_server();
        let api = Api::new(url, None, Some(std::time::Duration::from_secs(10)));
        let result = run(&api, Command::NeuronPending { space: None, limit });
        assert!(result.unwrap_err().contains("neurons"));
    }
}

#[test]
fn user_commands_send_the_user_key_as_one_segment() {
    sent(
        &["user", "delete", KEY],
        &format!("DELETE /api/users/{ENCODED}"),
    );
    sent(
        &["user", "revoke-sessions", KEY],
        &format!("DELETE /api/users/{ENCODED}/sessions"),
    );
}

#[test]
fn token_commands_send_user_and_token_keys_as_segments() {
    sent(
        &["token", "issue", KEY],
        &format!("POST /api/users/{ENCODED}/tokens"),
    );
    sent(
        &["token", "list", KEY],
        &format!("GET /api/users/{ENCODED}/tokens"),
    );
    sent(
        &["token", "revoke", "u1", KEY],
        &format!("DELETE /api/users/u1/tokens/{ENCODED}"),
    );
    sent(
        &["token", "rotate", KEY, KEY],
        &format!("POST /api/users/{ENCODED}/tokens/{ENCODED}/rotate"),
    );
}

#[test]
fn keys_the_url_rules_would_drop_are_refused_before_sending() {
    for key in [".", "..", ""] {
        let (url, seen) = recording_server();
        let api = Api::new(url, None, Some(std::time::Duration::from_secs(10)));
        let error = run(
            &api,
            Command::DocDelete {
                collection: "notes".into(),
                key: key.into(),
            },
        )
        .unwrap_err();
        assert!(error.contains("cannot be sent"), "{key:?}: {error}");
        assert!(
            seen.lock().unwrap().is_empty(),
            "{key:?} reached the server"
        );
    }
}

#[test]
fn dots_inside_a_key_are_sent_as_they_are() {
    sent(
        &["doc", "get", "notes", "v1.2..3"],
        "GET /api/documents/notes/v1.2..3",
    );
    sent(
        &["doc", "get", "notes", "..."],
        "GET /api/documents/notes/...",
    );
}

#[test]
fn the_path_encoder_keeps_unreserved_characters_and_escapes_the_rest() {
    assert_eq!(
        api_path(&["a-Z_0.9~", "ü", "+=&"], &[("q", "x y+z".into())]).unwrap(),
        "/a-Z_0.9~/%C3%BC/%2B%3D%26?q=x%20y%2Bz"
    );
    assert_eq!(api_path(&["jobs"], &[]).unwrap(), "/jobs");
}

#[cfg(feature = "enterprise")]
mod enterprise {
    use super::*;

    #[test]
    fn tenant_commands_send_the_name_as_one_segment() {
        sent(
            &["tenant", "suspend", KEY],
            &format!("POST /api/tenants/{ENCODED}"),
        );
        sent(
            &["tenant", "delete", KEY],
            &format!("DELETE /api/tenants/{ENCODED}"),
        );
    }

    #[test]
    fn neuron_commands_send_keys_and_spaces_as_data() {
        sent(
            &["neuron", "show", KEY],
            &format!("GET /api/documents/neurons/{ENCODED}"),
        );
        sent(
            &["neuron", "accept", KEY],
            &format!("POST /api/neurons/{ENCODED}/accept"),
        );
        sent(
            &["neuron", "graduation", KEY],
            &format!("GET /api/neurons/graduation?space_type={ENCODED}"),
        );
        sent(
            &["neuron", "list", "--space", KEY, "--status", "accepted"],
            &format!("GET /api/neurons?space_type={ENCODED}&status=accepted"),
        );
        sent(
            &["neuron", "pending", KEY, "--limit", "3"],
            &format!("GET /api/neurons?status=proposed&space_type={ENCODED}&limit=1000&offset=0"),
        );
        sent(
            &["neuron", "audit", KEY],
            &format!("GET /api/neurons?space_type={ENCODED}&status=accepted&limit=1000&offset=0"),
        );
        sent(
            &["draft", "accept", KEY],
            &format!("POST /api/construct/draft/{ENCODED}/accept"),
        );
    }

    #[test]
    fn job_commands_send_ids_and_filters_as_data() {
        sent(&["job", "status", KEY], &format!("GET /api/jobs/{ENCODED}"));
        sent(
            &["job", "cancel", KEY],
            &format!("POST /api/jobs/{ENCODED}/cancel"),
        );
        sent(
            &["job", "retry", KEY, "--idempotency-key", "r1"],
            &format!("POST /api/jobs/{ENCODED}/retry"),
        );
        sent(
            &["job", "list", "--kind", KEY, "--status", "a&b"],
            &format!("GET /api/jobs?kind={ENCODED}&status=a%26b"),
        );
    }
}

#[test]
fn dot_index_names_are_removed_by_query_only() {
    for name in [".", ".."] {
        sent(
            &["index", "drop", "users", name],
            &format!("DELETE /api/collections/users/indexes?name={name}"),
        );
        assert!(requests(&["index", "ensure", "users", "email", "--name", name]).is_empty());
    }
    sent(
        &["index", "drop", "users", "email.v1"],
        "DELETE /api/collections/users/indexes/email.v1",
    );
}
