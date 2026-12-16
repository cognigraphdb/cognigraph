//! `store check` through the real binary on a store whose rows share a value
//! under a unique index, as an earlier version could write them: each set of
//! rows is listed with its collection and index, exit 4 when nothing else is
//! wrong, exit 3 when the store also holds an unreadable row (which keeps the
//! store from opening), and the store file is not written.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use redb::{Database, TableDefinition};
use serde_json::json;

const DOCUMENTS: TableDefinition<'_, &str, &str> = TableDefinition::new("documents");

fn check(store: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN")
        .args(["store", "check"])
        .arg(store)
        .output()
        .unwrap()
}

fn unique(name: &str, field: &str, sparse: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec![field.into()],
        unique: true,
        sparse,
        name: Some(name.into()),
    }
}

/// A store with unique indexes over `embedding` and `email` and two rows
/// that hold distinct values, then `rows` written straight into the
/// documents table.
fn store(dir: &Path, rows: &[(&str, String)]) -> PathBuf {
    let path = dir.join("data.redb");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let backend = NativeBackend::open(&path).unwrap();
            backend
                .ensure_collection("items", CollectionType::Document)
                .await
                .unwrap();
            backend
                .ensure_index("items", &unique("embedding_index", "embedding", true))
                .await
                .unwrap();
            backend
                .ensure_index("items", &unique("email_index", "email", false))
                .await
                .unwrap();
            for (key, embedding, email) in [
                ("a", [1, 2], "a@example.test"),
                ("c", [3, 4], "c@example.test"),
            ] {
                backend
                    .create_document(
                        "items",
                        json!({"_key": key, "embedding": embedding, "email": email}),
                    )
                    .await
                    .unwrap();
            }
        });
    if !rows.is_empty() {
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(DOCUMENTS).unwrap();
            for (composite, text) in rows {
                table.insert(*composite, text.as_str()).unwrap();
            }
        }
        txn.commit().unwrap();
    }
    path
}

fn shared_rows() -> Vec<(&'static str, String)> {
    vec![
        (
            "items\u{0}b",
            json!({"_key": "b", "embedding": [1, 2], "email": "b@example.test"}).to_string(),
        ),
        (
            "items\u{0}d",
            json!({"_key": "d", "embedding": [5, 6], "email": "a@example.test"}).to_string(),
        ),
    ]
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn shared_values_are_listed_per_index_and_exit_four() {
    let temp = tempfile::tempdir().unwrap();
    let path = store(temp.path(), &shared_rows());
    let before = std::fs::read(&path).unwrap();
    let output = check(&path);
    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "shared\titems\temail_index\ta\td\nshared\titems\tembedding_index\ta\tb\n"
    );
    let stderr = text(&output.stderr);
    assert!(stderr.contains("every document row of"), "{stderr}");
    assert!(
        stderr.contains("2 sets of rows share a value under a unique index"),
        "{stderr}"
    );
    assert!(
        std::fs::read(&path).unwrap() == before,
        "store check wrote the store"
    );
}

#[test]
fn an_unreadable_row_keeps_exit_three_and_both_are_listed() {
    let temp = tempfile::tempdir().unwrap();
    let mut rows = shared_rows();
    rows.push(("items\u{0}broken", "{\"_key\":\"broken\",".to_string()));
    let path = store(temp.path(), &rows);
    let output = check(&path);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "{stdout}");
    assert!(lines[0].starts_with("items/broken\t"), "{stdout}");
    assert_eq!(
        &lines[1..],
        [
            "shared\titems\temail_index\ta\td",
            "shared\titems\tembedding_index\ta\tb"
        ]
    );
    let stderr = text(&output.stderr);
    assert!(stderr.contains("1 unreadable row in"), "{stderr}");
    assert!(
        stderr.contains("2 sets of rows share a value under a unique index"),
        "{stderr}"
    );
}

#[test]
fn a_clean_store_exits_zero() {
    let temp = tempfile::tempdir().unwrap();
    let path = store(temp.path(), &[]);
    let output = check(&path);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "");
    let stderr = text(&output.stderr);
    assert!(stderr.contains("every document row of"), "{stderr}");
    assert!(
        stderr.contains("no two rows of") && stderr.contains("share a value under a unique index"),
        "{stderr}"
    );
}
