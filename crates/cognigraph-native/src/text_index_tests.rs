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

/// Build an index and save its copy into `dir`, as a persistent store's
/// background save does.
fn saved(
    docs: &BTreeMap<String, Value>,
    fields: &[String],
    version: &str,
    dir: &std::path::Path,
    identity: &str,
) -> TextIndex {
    let index = TextIndex::build(docs, fields, version).unwrap();
    assert!(index.save(dir, identity).unwrap());
    index
}

/// The shared rule refuses at least what the index library asserts on.
#[test]
fn every_accepted_field_name_is_one_the_index_can_hold() {
    for name in ["", "-", "-a", "a", "a-b", "a.b", "é", " ", "_key", KEY_RANK] {
        let accepted = validate_text_search_fields(&[name.to_string()]).is_ok();
        let holdable = tantivy::schema::is_valid_field_name(name);
        let own = name == "_key" || name == KEY_RANK;
        assert_eq!(accepted, holdable && !own, "`{name}`");
    }
}

#[test]
fn warm_open_requires_exact_identity_schema_and_generation() {
    let dir = std::env::temp_dir().join(format!("cognigraph-index-{}", uuid::Uuid::new_v4()));
    let fields = vec!["a".into(), "b".into()];
    let identity = index_identity(Some("database-one"), "docs", &fields);
    let docs = BTreeMap::from([("one".into(), serde_json::json!({"a": "rust"}))]);
    drop(saved(&docs, &fields, "revision-one", &dir, &identity));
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

/// A saved index holds words as they were read when it was built. One that
/// read them another way (here the library's own rule, which an earlier
/// version used) would miss words the query now looks for, so it is not
/// opened, whatever its stamps say.
#[test]
fn a_saved_index_that_read_words_differently_is_not_opened() {
    let dir = TempDir::new();
    std::fs::create_dir_all(&dir.0).unwrap();
    let fields = vec!["a".to_string()];
    let identity = index_identity(None, "docs", &fields);
    let mut schema = Schema::builder();
    let key = schema.add_text_field("_key", STRING | STORED);
    schema.add_u64_field(KEY_RANK, FAST);
    let text = schema.add_text_field("a", tantivy::schema::TEXT);
    let index = Index::create_in_dir(&dir.0, schema.build()).unwrap();
    let mut writer = index.writer::<TantivyDocument>(15_000_000).unwrap();
    writer
        .add_document(tantivy::doc!(key => "one", text => "ΣΟΦΟΣ"))
        .unwrap();
    writer.commit().unwrap();
    drop(writer);
    std::fs::write(dir.0.join("IDENTITY"), &identity).unwrap();
    std::fs::write(dir.0.join("REVISION"), "1").unwrap();
    assert!(TextIndex::open_if_current(&dir.0, &fields, "1", &identity).is_none());

    std::fs::remove_dir_all(&dir.0).unwrap();
    let docs = documents(&[("one", "ΣΟΦΟΣ")]);
    drop(saved(&docs, &fields, "1", &dir.0, &identity));
    let warm = TextIndex::open_if_current(&dir.0, &fields, "1", &identity).unwrap();
    for form in ["ΣΟΦΟΣ", "σοφος", "Σοφος"] {
        assert_eq!(keys(&warm, form), ["one"], "{form}");
        assert_eq!(warm.term_coverage(form), 1.0, "{form}");
    }
}

/// A search that already holds an index opened from a saved copy must keep
/// reading the contents it was opened with while the next revision's copy
/// replaces the same directory. The index library otherwise polls the
/// directory and swaps the newer files in under the reader.
#[test]
fn an_index_in_use_keeps_its_contents_while_its_directory_is_replaced() {
    let dir = TempDir::new();
    let fields = vec!["a".to_string()];
    let identity = index_identity(Some("database"), "docs", &fields);
    drop(saved(
        &documents(&[("one", "alpha")]),
        &fields,
        "revision-one",
        &dir.0,
        &identity,
    ));
    let held = TextIndex::open_if_current(&dir.0, &fields, "revision-one", &identity).unwrap();
    assert_eq!(keys(&held, "alpha"), ["one"]);

    std::fs::remove_dir_all(&dir.0).unwrap();
    let rebuilt = saved(
        &documents(&[("two", "beta"), ("three", "beta")]),
        &fields,
        "revision-two",
        &dir.0,
        &identity,
    );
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
    drop(saved(&docs, &fields, "revision-one", &dir.0, &identity));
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

/// An index opened from a saved copy has nothing to save; saving it writes
/// nothing, not even the directory.
#[test]
fn an_index_opened_from_a_saved_copy_is_not_saved_again() {
    let dir = TempDir::new();
    let fields = vec!["a".to_string()];
    let identity = index_identity(None, "docs", &fields);
    drop(saved(
        &documents(&[("one", "alpha")]),
        &fields,
        "r1",
        &dir.0,
        &identity,
    ));
    let warm = TextIndex::open_if_current(&dir.0, &fields, "r1", &identity).unwrap();
    let elsewhere = dir.0.join("elsewhere");
    assert!(!warm.save(&elsewhere, &identity).unwrap());
    assert!(!elsewhere.exists());
}

/// The stamps are written after the index files, so a copy cut short before
/// them never opens.
#[test]
fn a_copy_without_its_stamps_does_not_open() {
    let dir = TempDir::new();
    let fields = vec!["a".to_string()];
    let identity = index_identity(None, "docs", &fields);
    drop(saved(
        &documents(&[("one", "alpha")]),
        &fields,
        "r1",
        &dir.0,
        &identity,
    ));
    std::fs::remove_file(dir.0.join("REVISION")).unwrap();
    assert!(TextIndex::open_if_current(&dir.0, &fields, "r1", &identity).is_none());
}

/// A search answers the same from the index it built and from that index's
/// saved copy: hits, order, scores and term coverage.
#[test]
fn a_saved_copy_answers_like_the_index_it_was_saved_from() {
    let dir = TempDir::new();
    let fields = vec!["a".to_string()];
    let identity = index_identity(None, "docs", &fields);
    let docs = documents(&[
        ("one", "alpha beta"),
        ("two", "alpha"),
        ("three", "gamma alpha alpha"),
    ]);
    let built = saved(&docs, &fields, "r1", &dir.0, &identity);
    let warm = TextIndex::open_if_current(&dir.0, &fields, "r1", &identity).unwrap();
    assert_eq!(
        built.search("alpha beta", 10).unwrap(),
        warm.search("alpha beta", 10).unwrap()
    );
    assert_eq!(
        built.term_coverage("alpha delta"),
        warm.term_coverage("alpha delta")
    );
}

/// Keys `d0000`.. for `count` documents with the same text, so every one
/// scores the same.
fn tied(count: usize, text: &str) -> BTreeMap<String, Value> {
    (0..count)
        .map(|n| (format!("d{n:04}"), serde_json::json!({"a": text})))
        .collect()
}

#[test]
fn equal_scores_are_returned_in_key_order_whatever_the_build() {
    // Enough documents that the writer spreads them over more than one
    // segment, whose order differs from build to build. Each build must cut
    // the tied documents at the limit the same way: lowest keys first.
    let expected: Vec<String> = (0..10).map(|n| format!("d{n:04}")).collect();
    for build in 0..8 {
        let index = TextIndex::build(&tied(3_000, "needle"), &["a".into()], "1").unwrap();
        assert_eq!(keys(&index, "needle"), expected, "build {build}");
    }
}

#[test]
fn a_tie_across_the_limit_keeps_the_better_scores_first() {
    // Five documents that score higher, then a tie wider than the room left.
    let mut docs = tied(3_000, "needle");
    for n in 2_990..2_995 {
        docs.insert(
            format!("d{n:04}"),
            serde_json::json!({"a": "needle needle"}),
        );
    }
    let mut expected: Vec<String> = (2_990..2_995).map(|n| format!("d{n:04}")).collect();
    expected.extend((0..5).map(|n| format!("d{n:04}")));
    for build in 0..8 {
        let index = TextIndex::build(&docs, &["a".into()], "1").unwrap();
        assert_eq!(keys(&index, "needle"), expected, "build {build}");
    }
}
