//! Through the real binary: a server reply whose collection entry the
//! import would refuse is not published by `export` (no file, nothing on
//! standard output), the import of the same bytes sends nothing, and valid
//! snapshots, legacy ones that leave settings out and large ones sent in
//! several parts, go from `export` to `import` unchanged.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

/// Serve the snapshot on GET and acknowledge the collections in each POST.
fn serve(body: String) -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let posts = Arc::new(Mutex::new(Vec::new()));
    let kept = posts.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut buffer = [0u8; 64 * 1024];
            let head_end = loop {
                if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at + 4;
                }
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break request.len(),
                    Ok(n) => request.extend_from_slice(&buffer[..n]),
                }
            };
            let head = String::from_utf8_lossy(&request[..head_end]).to_lowercase();
            let reply = if head.starts_with("post") {
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map(|value| value.trim().parse().unwrap())
                    .unwrap_or(0);
                while request.len() < head_end + length {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                }
                kept.lock().unwrap().push(request[head_end..].to_vec());
                let part: serde_json::Value = serde_json::from_slice(&request[head_end..]).unwrap();
                serde_json::json!({"status":"imported","collections":part["collections"].as_object().unwrap().len()}).to_string()
            } else {
                body.clone()
            };
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .as_bytes(),
            );
        }
    });
    (format!("http://{address}"), posts)
}

fn cli(url: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cognigraph"));
    command
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN")
        .args(["--url", url]);
    command
}

fn export_to(url: &str, out: &Path) -> Output {
    cli(url)
        .arg("export")
        .arg("--out")
        .arg(out)
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn files(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

const MALFORMED: [&str; 7] = [
    r#"{"documents":{"a":{"_key":"other"}}}"#,
    r#"{"documents":{"a":{"_id":"good/a"}}}"#,
    r#"{"documents":{"a":42}}"#,
    r#"{"type":"graph","indexes":{},"documents":{}}"#,
    r#"{"type":null,"documents":{"a":{}}}"#,
    r#"{"indexes":{"fields":["v"]},"documents":{"a":{}}}"#,
    r#"{"documents":{"a":{}},"type":"graph"}"#,
];

#[test]
fn an_entry_the_import_refuses_is_never_published_nor_sent() {
    for bad in MALFORMED {
        let body = format!(
            r#"{{"collections":{{"good":{{"type":"document","documents":{{"k":{{"pad":"{}"}}}}}},"zbad":{bad}}}}}"#,
            "x".repeat(995)
        );
        let (url, posts) = serve(body.clone());
        let temp = tempfile::tempdir().unwrap();

        let out = temp.path().join("snapshot.json");
        let exported = export_to(&url, &out);
        assert_ne!(exported.status.code(), Some(0), "{bad}: exported");
        assert!(
            stderr(&exported).contains("zbad"),
            "{bad}: {}",
            stderr(&exported)
        );
        assert!(
            files(temp.path()).is_empty(),
            "{bad}: {:?}",
            files(temp.path())
        );

        let printed = cli(&url).arg("export").output().unwrap();
        assert_ne!(printed.status.code(), Some(0), "{bad}: printed");
        assert!(printed.stdout.is_empty(), "{bad}: wrote to stdout");

        // The importer refuses the same bytes before sending anything.
        let file = temp.path().join("given.json");
        std::fs::write(&file, &body).unwrap();
        let imported = cli(&url)
            .args(["import", "--part-bytes", "1024"])
            .arg(&file)
            .output()
            .unwrap();
        assert_ne!(imported.status.code(), Some(0), "{bad}: imported");
        assert!(
            stderr(&imported).contains("zbad"),
            "{bad}: {}",
            stderr(&imported)
        );
        assert!(posts.lock().unwrap().is_empty(), "{bad}: a part was sent");
    }
}

/// Every document key the import requests carry, per collection.
fn sent_keys(posts: &[Vec<u8>]) -> Vec<(String, String)> {
    let mut keys = Vec::new();
    for post in posts {
        let body: serde_json::Value = serde_json::from_slice(post).unwrap();
        for (name, entry) in body["collections"].as_object().unwrap() {
            for key in entry["documents"].as_object().unwrap().keys() {
                keys.push((name.clone(), key.clone()));
            }
        }
    }
    keys.sort();
    keys
}

#[test]
fn legacy_and_large_snapshots_go_from_export_to_import() {
    let large: Vec<String> = (0..400)
        .map(|i| {
            format!(
                r#""k{i:03}":{{"_key":"k{i:03}","_id":"notes/k{i:03}","text":"{}"}}"#,
                "x".repeat(200)
            )
        })
        .collect();
    for (body, parts) in [
        (
            r#"{"collections":{"plain":{"documents":{"a":{"n":1}}},"bare":{},"typed":{"type":"edge","indexes":[],"documents":{}}}}"#.to_string(),
            1,
        ),
        (
            format!(
                r#"{{"collections":{{"notes":{{"type":"document","indexes":[{{"fields":["text"],"unique":false}}],"documents":{{{}}}}}}}}}"#,
                large.join(",")
            ),
            2,
        ),
    ] {
        let (url, posts) = serve(body.clone());
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("snapshot.json");
        let exported = export_to(&url, &out);
        assert_eq!(exported.status.code(), Some(0), "{}", stderr(&exported));
        assert_eq!(std::fs::read(&out).unwrap(), body.as_bytes());

        let imported = cli(&url)
            .args(["import", "--part-bytes", "16384"])
            .arg(&out)
            .output()
            .unwrap();
        assert_eq!(imported.status.code(), Some(0), "{}", stderr(&imported));
        let posts = posts.lock().unwrap();
        assert!(posts.len() >= parts, "{} requests", posts.len());
        let given: serde_json::Value = serde_json::from_str(&body).unwrap();
        let mut expected = Vec::new();
        for (name, entry) in given["collections"].as_object().unwrap() {
            for key in entry
                .get("documents")
                .and_then(|docs| docs.as_object())
                .into_iter()
                .flat_map(|docs| docs.keys())
            {
                expected.push((name.clone(), key.clone()));
            }
        }
        expected.sort();
        assert_eq!(sent_keys(&posts), expected);
    }
}
