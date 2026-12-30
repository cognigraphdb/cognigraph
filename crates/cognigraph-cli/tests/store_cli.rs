//! The offline `store` commands through the real binary: a store holding a
//! row the JSON parser cannot read is listed, the row's text is written out,
//! and a new store without it is published; the source is not changed, no
//! file is replaced, and a store another process holds open is refused.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use redb::{Database, TableDefinition};
use serde_json::json;

const DOCUMENTS: TableDefinition<'_, &str, &str> = TableDefinition::new("documents");

fn cli(args: &[&str], paths: &[&Path]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cognigraph"));
    command
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN")
        .args(args);
    for path in paths {
        command.arg(path);
    }
    command.output().unwrap()
}

fn too_deep_text() -> String {
    let levels = 140;
    format!(
        "{{\"_key\":\"bad\",\"email\":\"bad@example.test\",\"n\":{}1{}}}",
        "{\"n\":".repeat(levels),
        "}".repeat(levels)
    )
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A store with a unique index, a readable row `ok` and, when asked, a row
/// `bad` rewritten to text the parser cannot read.
fn store(dir: &Path, unreadable: bool) -> PathBuf {
    let path = dir.join("data.redb");
    runtime().block_on(async {
        let backend = NativeBackend::open(&path).unwrap();
        backend
            .ensure_collection("docs", CollectionType::Document)
            .await
            .unwrap();
        let index = IndexDef {
            index_type: IndexType::Persistent,
            fields: vec!["email".into()],
            unique: true,
            sparse: false,
            name: None,
        };
        backend.ensure_index("docs", &index).await.unwrap();
        for (key, email) in [("ok", "ok@example.test"), ("bad", "bad@example.test")] {
            backend
                .create_document("docs", json!({ "_key": key, "email": email }))
                .await
                .unwrap();
        }
    });
    if unreadable {
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(DOCUMENTS)
            .unwrap()
            .insert("docs\u{0}bad", too_deep_text().as_str())
            .unwrap();
        txn.commit().unwrap();
    }
    path
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn check_lists_the_unreadable_row_and_exits_three() {
    let temp = tempfile::tempdir().unwrap();
    let clean = temp.path().join("clean");
    std::fs::create_dir(&clean).unwrap();
    let clean = store(&clean, false);
    let ok = cli(&["store", "check"], &[&clean]);
    assert_eq!(ok.status.code(), Some(0), "{}", stderr(&ok));
    assert!(ok.stdout.is_empty());

    let path = store(temp.path(), true);
    let found = cli(&["store", "check"], &[&path]);
    assert_eq!(found.status.code(), Some(3), "{}", stderr(&found));
    let stdout = String::from_utf8(found.stdout).unwrap();
    let fields: Vec<&str> = stdout.trim_end().split('\t').collect();
    assert_eq!(fields[0], "docs/bad", "{stdout}");
    assert_eq!(fields[1], format!("{} bytes", too_deep_text().len()));
    assert!(fields[2].contains("recursion limit"), "{stdout}");
    assert_eq!(stdout.lines().count(), 1);

    let missing = cli(&["store", "check"], &[&temp.path().join("absent.redb")]);
    assert_eq!(missing.status.code(), Some(2), "{}", stderr(&missing));
    assert!(!temp.path().join("absent.redb").exists());
}

#[test]
fn an_option_shaped_key_can_be_exported_and_removed_from_a_copy() {
    let temp = tempfile::tempdir().unwrap();
    let source = store(temp.path(), false);
    let exported = temp.path().join("row.json");
    let repaired = temp.path().join("repaired.redb");
    let text = too_deep_text().replace("\"bad\"", "\"--reason\"");
    {
        let db = Database::create(&source).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(DOCUMENTS)
            .unwrap()
            .insert("docs\u{0}--reason", text.as_str())
            .unwrap();
        txn.commit().unwrap();
    }
    for (action, flag, destination) in [
        ("export-row", "--out", &exported),
        ("remove-row", "--output", &repaired),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_cognigraph"))
            .args(["store", action])
            .arg(&source)
            .args(["docs", "--reason", flag])
            .arg(destination)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(0), "{}", stderr(&result));
    }
    assert_eq!(std::fs::read_to_string(exported).unwrap(), text);
    assert_eq!(cli(&["store", "check"], &[&source]).status.code(), Some(3));
    assert_eq!(
        cli(&["store", "check"], &[&repaired]).status.code(),
        Some(0)
    );
}

#[test]
fn export_row_writes_the_stored_text_owner_only_and_never_replaces() {
    let temp = tempfile::tempdir().unwrap();
    let path = store(temp.path(), true);
    let out = temp.path().join("bad.json");
    let written = cli(&["store", "export-row"], &[&path]);
    assert_eq!(
        written.status.code(),
        Some(2),
        "a missing --out is a usage error"
    );
    let written = Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .args(["store", "export-row"])
        .arg(&path)
        .args(["docs", "bad", "--out"])
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(written.status.code(), Some(0), "{}", stderr(&written));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), too_deep_text());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&out).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let again = Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .args(["store", "export-row"])
        .arg(&path)
        .args(["docs", "ok", "--out"])
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(again.status.code(), Some(2), "{}", stderr(&again));
    assert!(stderr(&again).contains("already exists"));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), too_deep_text());

    let absent = Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .args(["store", "export-row"])
        .arg(&path)
        .args(["docs", "nope", "--out"])
        .arg(temp.path().join("nope.json"))
        .output()
        .unwrap();
    assert_eq!(absent.status.code(), Some(1), "{}", stderr(&absent));
    assert!(!temp.path().join("nope.json").exists());
}

fn remove_row(path: &Path, key: &str, output: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .args(["store", "remove-row"])
        .arg(path)
        .args(["docs", key, "--output"])
        .arg(output)
        .output()
        .unwrap()
}

fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".cg-"))
        .collect()
}

#[test]
fn remove_row_publishes_a_store_that_opens_and_leaves_the_source_alone() {
    for name in [
        "repaired.redb".to_string(),
        format!("{}.redb", "r".repeat(250)),
    ] {
        check_repair(&name);
    }
}

fn check_repair(name: &str) {
    let temp = tempfile::tempdir().unwrap();
    let path = store(temp.path(), true);
    let before = std::fs::read(&path).unwrap();
    let output = temp.path().join(name);

    let readable = remove_row(&path, "ok", &output);
    assert_eq!(readable.status.code(), Some(1), "{}", stderr(&readable));
    assert!(stderr(&readable).contains("can be read"));
    assert!(!output.exists());
    assert_eq!(leftovers(temp.path()), Vec::<String>::new());

    let repaired = remove_row(&path, "bad", &output);
    assert_eq!(repaired.status.code(), Some(0), "{}", stderr(&repaired));
    assert!(
        std::fs::read(&path).unwrap() == before,
        "the source changed"
    );
    assert_eq!(leftovers(temp.path()), Vec::<String>::new());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode(&output),
            mode(&path),
            "the copy keeps the source's mode"
        );
    }
    runtime().block_on(async {
        let backend = NativeBackend::open(&output).unwrap();
        assert!(backend.get_document("docs", "ok").await.unwrap().is_some());
        assert_eq!(backend.get_document("docs", "bad").await.unwrap(), None);
        backend
            .create_document(
                "docs",
                json!({ "_key": "again", "email": "bad@example.test" }),
            )
            .await
            .unwrap();
    });
    let check = cli(&["store", "check"], &[&output]);
    assert_eq!(check.status.code(), Some(0), "{}", stderr(&check));

    let copy = std::fs::read(&output).unwrap();
    let again = remove_row(&path, "bad", &output);
    assert!(std::fs::read(&output).unwrap() == copy);
    assert!(std::fs::read(&path).unwrap() == before);
    assert_eq!(leftovers(temp.path()), Vec::<String>::new());
    assert_eq!(again.status.code(), Some(2), "{}", stderr(&again));
    assert!(stderr(&again).contains("already exists"));
}

/// Gives a store the version of the format before the current one. It has no
/// vectors, so its rows are the same in both.
fn make_earlier(path: &Path) {
    let db = Database::create(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let meta = TableDefinition::<&str, u32>::new("meta");
        let mut meta = txn.open_table(meta).unwrap();
        let current = meta.insert("schema_version", 3).unwrap().unwrap();
        assert_eq!(current.value(), 4);
    }
    let vectors = TableDefinition::<&str, &[u8]>::new("vectors");
    assert!(txn.delete_table(vectors).unwrap());
    txn.commit().unwrap();
}

#[test]
fn upgrade_moves_a_store_of_an_earlier_format_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let path = store(dir.path(), true);
    make_earlier(&path);
    // Those that only read a store do not move it.
    let before = std::fs::read(&path).unwrap();
    assert_eq!(cli(&["store", "check"], &[&path]).status.code(), Some(3));
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let server = Database::open(&path).unwrap();
    let held = cli(&["store", "upgrade"], &[&path]);
    assert_eq!(held.status.code(), Some(1));
    let said = String::from_utf8(held.stderr).unwrap();
    assert!(
        said.contains("stop the server that uses it first"),
        "{said}"
    );
    drop(server);

    let moved = cli(&["store", "upgrade"], &[&path]);
    assert_eq!(moved.status.code(), Some(0));
    let said = String::from_utf8(moved.stderr).unwrap();
    assert!(said.contains("from format 3 to 4"), "{said}");
    assert!(!said.contains("make sure"), "{said}");
    assert!(said.contains("had format 3 and has format 4 now"), "{said}");
    // The row that cannot be read is still there for a repair.
    assert_eq!(cli(&["store", "check"], &[&path]).status.code(), Some(3));
    let after = std::fs::read(&path).unwrap();
    let again = cli(&["store", "upgrade"], &[&path]);
    assert_eq!(again.status.code(), Some(0));
    let said = String::from_utf8(again.stderr).unwrap();
    assert!(said.contains("has format 4 already"), "{said}");
    assert_eq!(std::fs::read(&path).unwrap(), after);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

    let absent = cli(&["store", "upgrade"], &[&dir.path().join("absent.redb")]);
    assert_eq!(absent.status.code(), Some(2));
}

#[test]
fn a_store_another_process_holds_open_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let path = store(temp.path(), false);
    let _server = NativeBackend::open(&path).unwrap();
    let check = cli(&["store", "check"], &[&path]);
    assert_eq!(check.status.code(), Some(1), "{}", stderr(&check));
    assert!(
        stderr(&check).contains("open in another process"),
        "{}",
        stderr(&check)
    );
    let output = temp.path().join("copy.redb");
    let removed = remove_row(&path, "ok", &output);
    assert_eq!(removed.status.code(), Some(1), "{}", stderr(&removed));
    assert!(!output.exists());
    assert_eq!(leftovers(temp.path()), Vec::<String>::new());
}

#[test]
fn a_store_left_by_a_killed_server_is_recovered_and_said_so() {
    let temp = tempfile::tempdir().unwrap();
    let path = store(temp.path(), true);
    let image = temp.path().join("crashed.redb");
    let writer = Database::open(&path).unwrap();
    std::fs::copy(&path, &image).unwrap();
    drop(writer);
    let check = cli(&["store", "check"], &[&image]);
    assert_eq!(check.status.code(), Some(3), "{}", stderr(&check));
    assert!(
        stderr(&check).contains("recovered in place"),
        "{}",
        stderr(&check)
    );
    let again = cli(&["store", "check"], &[&image]);
    assert_eq!(again.status.code(), Some(3), "{}", stderr(&again));
    assert!(!stderr(&again).contains("recovered"), "{}", stderr(&again));
}

/// A limit on the size of files this process may write stands in for a full
/// disk: the write fails part-way.
#[test]
fn a_failed_row_export_leaves_nothing_and_can_be_repeated() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("store");
    std::fs::create_dir(&dir).unwrap();
    let path = store(&dir, false);
    let text = format!(r#"{{"_key":"bad","text":"{}"}}"#, "x".repeat(16 << 20));
    let db = Database::create(&path).unwrap();
    let txn = db.begin_write().unwrap();
    txn.open_table(DOCUMENTS)
        .unwrap()
        .insert("docs\u{0}bad", text.as_str())
        .unwrap();
    txn.commit().unwrap();
    drop(db);
    let out = temp.path().join("row.json");
    let export = |limited: bool| {
        let limit = if limited {
            "trap '' XFSZ; ulimit -f 8192; "
        } else {
            ""
        };
        Command::new("sh")
            .arg("-c")
            .arg(format!(
                r#"{limit}exec "$0" store export-row "$1" docs bad --out "$2""#
            ))
            .arg(env!("CARGO_BIN_EXE_cognigraph"))
            .args([&path, &out])
            .output()
            .unwrap()
    };
    let failed = export(true);
    assert_eq!(failed.status.code(), Some(1), "{}", stderr(&failed));
    assert!(stderr(&failed).contains("row.json"), "{}", stderr(&failed));
    let left = std::fs::read_dir(temp.path()).unwrap();
    let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["store"]);
    let repeated = export(false);
    assert_eq!(repeated.status.code(), Some(0), "{}", stderr(&repeated));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), text);
}
