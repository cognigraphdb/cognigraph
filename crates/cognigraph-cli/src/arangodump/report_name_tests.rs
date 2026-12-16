//! A report beside the store may have any name the report writer can
//! publish, however long, while a name that only differs from the store's by
//! case or Unicode form still names the store where the directory folds
//! names; the comparison leaves nothing behind.

use super::*;
use std::path::{Path, PathBuf};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/arangodump/3.12/shop-plain")
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn run(output: &Path, report: &Path, dry_run: bool) -> Outcome {
    let options = Options {
        dump: fixture(),
        output: output.to_path_buf(),
        dry_run,
        report: Some(report.to_path_buf()),
        limits: Default::default(),
    };
    import(&options, Stage::Never)
}

/// The longest name the usual filesystems allow; the writer stages the
/// report under a temporary name of its own length.
const LONGEST: usize = 255;

fn name(fill: char, bytes: usize) -> String {
    format!("{}.json", fill.to_string().repeat(bytes - 5))
}

/// Whether `dir` treats `first` and `second` as one name.
fn folds(dir: &Path, first: &str, second: &str) -> bool {
    assert!(entries(dir).is_empty());
    let probe = dir.join(first);
    std::fs::File::create_new(&probe).unwrap();
    let folded = dir.join(second).try_exists().unwrap();
    std::fs::remove_file(probe).unwrap();
    assert!(entries(dir).is_empty());
    folded
}

#[test]
fn a_long_report_name_beside_the_store_is_accepted_in_a_dry_run() {
    for bytes in [200, LONGEST] {
        let temp = tempfile::tempdir().unwrap();
        let report = name('0', bytes);
        let outcome = run(
            &temp.path().join("db.redb"),
            &temp.path().join(&report),
            true,
        );
        assert_eq!(outcome.code, EXIT_OK, "{bytes}: {:?}", outcome.message);
        assert_eq!(entries(temp.path()), [report], "{bytes}");
    }
}

#[test]
fn a_long_report_name_beside_the_store_is_published_with_the_store() {
    let temp = tempfile::tempdir().unwrap();
    let report = name('7', LONGEST);
    let outcome = run(
        &temp.path().join("db.redb"),
        &temp.path().join(&report),
        false,
    );
    assert_eq!(outcome.code, EXIT_OK, "{:?}", outcome.message);
    assert_eq!(entries(temp.path()), [report, "db.redb".to_string()]);
}

#[test]
fn a_long_report_name_in_another_directory_is_accepted() {
    let temp = tempfile::tempdir().unwrap();
    for dir in ["a", "b"] {
        std::fs::create_dir(temp.path().join(dir)).unwrap();
    }
    let report = name('1', 200);
    let outcome = run(
        &temp.path().join("a").join("db.redb"),
        &temp.path().join("b").join(&report),
        true,
    );
    assert_eq!(outcome.code, EXIT_OK, "{:?}", outcome.message);
    assert!(entries(&temp.path().join("a")).is_empty());
    assert_eq!(entries(&temp.path().join("b")), [report]);
}

#[test]
fn long_names_that_differ_only_by_case_name_the_store_where_case_folds() {
    let temp = tempfile::tempdir().unwrap();
    let stem = "x".repeat(190);
    let output = format!("{stem}.redb");
    let report = format!("{}.REDB", stem.to_uppercase());
    let folded = folds(temp.path(), &output, &report);
    let outcome = run(&temp.path().join(&output), &temp.path().join(&report), true);
    if folded {
        assert_eq!(outcome.code, EXIT_USAGE);
        assert!(
            outcome
                .message
                .unwrap()
                .contains("--report and --output must differ")
        );
        assert!(entries(temp.path()).is_empty());
    } else {
        assert_eq!(outcome.code, EXIT_OK, "{:?}", outcome.message);
        assert_eq!(entries(temp.path()), [report]);
    }
}

#[test]
fn names_in_another_unicode_form_name_the_store_where_the_form_folds() {
    let temp = tempfile::tempdir().unwrap();
    // The same text composed (NFC) and decomposed (NFD).
    let output = "caf\u{e9}.redb";
    let report = "cafe\u{301}.redb";
    let folded = folds(temp.path(), output, report);
    let outcome = run(&temp.path().join(output), &temp.path().join(report), true);
    if folded {
        assert_eq!(outcome.code, EXIT_USAGE, "{:?}", outcome.message);
        assert!(entries(temp.path()).is_empty());
    } else {
        assert_eq!(outcome.code, EXIT_OK, "{:?}", outcome.message);
        assert_eq!(entries(temp.path()), [report]);
    }
}
