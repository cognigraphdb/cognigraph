use std::time::Duration;

use super::*;

/// Unique index directory, removed on drop.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("cognigraph-index-{}", uuid::Uuid::new_v4())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn documents(rows: &[(&str, &str)]) -> BTreeMap<String, Value> {
    rows.iter()
        .map(|(key, text)| ((*key).to_string(), serde_json::json!({"a": text})))
        .collect()
}

fn keys(index: &TextIndex, query: &str) -> Vec<String> {
    index
        .search(query, 10)
        .unwrap()
        .into_iter()
        .map(|(_, key)| key)
        .collect()
}

#[test]
fn warm_open_requires_exact_identity_schema_and_generation() {
    let dir = std::env::temp_dir().join(format!("cognigraph-index-{}", uuid::Uuid::new_v4()));
    let fields = vec!["a".into(), "b".into()];
    let identity = index_identity(Some("database-one"), "docs", &fields);
    let docs = BTreeMap::from([("one".into(), serde_json::json!({"a": "rust"}))]);
    drop(TextIndex::build(&docs, &fields, "revision-one", Some(&dir), &identity).unwrap());
    assert!(TextIndex::open_if_current(&dir, &fields, "revision-one", &identity).is_some());
    assert!(TextIndex::open_if_current(&dir, &fields, "revision-two", &identity).is_none());
    assert!(
        TextIndex::open_if_current(&dir, &fields, "revision-one", "different collection").is_none()
    );
    assert!(
        TextIndex::open_if_current(
            &dir,
            &fields,
            "revision-one",
            &index_identity(Some("database-two"), "docs", &fields)
        )
        .is_none()
    );
    // Merely finding the requested field in an old schema is insufficient.
    assert!(TextIndex::open_if_current(&dir, &["a".into()], "revision-one", &identity).is_none());
    std::fs::remove_file(dir.join("REVISION")).unwrap();
    std::fs::write(dir.join("GENERATION"), "1").unwrap();
    assert!(TextIndex::open_if_current(&dir, &fields, "revision-one", &identity).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A search that already holds an index must keep reading the contents it was
/// built from while the next revision replaces the same directory (CG-99).
/// The index library otherwise polls the directory and swaps the newer files
/// in under the reader.
#[test]
fn an_index_in_use_keeps_its_contents_while_its_directory_is_rebuilt() {
    let dir = TempDir::new();
    let fields = vec!["a".to_string()];
    let identity = index_identity(Some("database"), "docs", &fields);
    let held = TextIndex::build(
        &documents(&[("one", "alpha")]),
        &fields,
        "revision-one",
        Some(&dir.0),
        &identity,
    )
    .unwrap();
    assert_eq!(keys(&held, "alpha"), ["one"]);

    let rebuilt = TextIndex::build(
        &documents(&[("two", "beta"), ("three", "beta")]),
        &fields,
        "revision-two",
        Some(&dir.0),
        &identity,
    )
    .unwrap();
    // Longer than the library's half-second directory poll.
    std::thread::sleep(Duration::from_millis(1_500));

    assert_eq!(keys(&held, "alpha"), ["one"]);
    assert!(keys(&held, "beta").is_empty());
    assert_eq!(keys(&rebuilt, "beta"), ["three", "two"]);
    assert!(keys(&rebuilt, "alpha").is_empty());
}

/// A warm start reads the saved index as it is and never rewrites it.
#[test]
fn a_warm_start_leaves_the_saved_files_untouched() {
    let dir = TempDir::new();
    let fields = vec!["a".to_string()];
    let identity = index_identity(None, "docs", &fields);
    let docs = documents(&[("one", "alpha")]);
    drop(TextIndex::build(&docs, &fields, "revision-one", Some(&dir.0), &identity).unwrap());
    let listing = || {
        let mut names: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), entry.metadata().unwrap().len())
            })
            .collect();
        names.sort();
        names
    };
    let before = listing();
    let first = TextIndex::open_if_current(&dir.0, &fields, "revision-one", &identity).unwrap();
    let second = TextIndex::open_if_current(&dir.0, &fields, "revision-one", &identity).unwrap();
    assert_eq!(keys(&first, "alpha"), ["one"]);
    assert_eq!(keys(&second, "alpha"), ["one"]);
    assert_eq!(listing(), before);
}
