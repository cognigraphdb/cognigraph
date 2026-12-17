//! The report is published apart from the dump and the store: a report path
//! inside the dump directory, however it is spelled, or naming the store
//! under another spelling, is a usage error before anything is read or
//! written, in a dry run as in an import.

use super::*;
use cognigraph_native::NativeBackend;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/arangodump")
        .join(name)
}

fn copy_fixture(name: &str, into: &Path) -> PathBuf {
    let target = into.join("dump");
    std::fs::create_dir(&target).unwrap();
    for entry in std::fs::read_dir(fixture(name)).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
    }
    target
}

/// Every entry of a directory with the SHA-256 of its bytes.
fn hashes(dir: &Path) -> BTreeMap<String, String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let digest = Sha256::digest(std::fs::read(entry.path()).unwrap());
            (
                entry.file_name().to_string_lossy().into_owned(),
                digest
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
            )
        })
        .collect()
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn options(dump: &Path, output: &Path, report: &Path, dry_run: bool) -> Options {
    Options {
        dump: dump.to_path_buf(),
        output: output.to_path_buf(),
        dry_run,
        report: Some(report.to_path_buf()),
        limits: Default::default(),
    }
}

/// Whether the directory folds the case of names, as the default macOS and
/// Windows filesystems do.
fn folds_case(dir: &Path) -> bool {
    let probe = dir.join("CaseProbe");
    std::fs::write(&probe, b"").unwrap();
    let folded = dir.join("caseprobe").exists();
    std::fs::remove_file(probe).unwrap();
    folded
}

#[test]
fn a_report_over_a_dump_file_is_refused_in_a_dry_run_and_an_import() {
    let temp = tempfile::tempdir().unwrap();
    let dump = copy_fixture("3.12/shop-plain", temp.path());
    let before = hashes(&dump);
    let output = temp.path().join("store.redb");
    for dry_run in [true, false] {
        let outcome = import(
            &options(&dump, &output, &dump.join("dump.json"), dry_run),
            Stage::Never,
        );
        assert_eq!(outcome.code, EXIT_USAGE, "dry run {dry_run}");
        assert!(outcome.report.is_none());
        assert!(
            outcome.message.as_deref().unwrap().contains("dump"),
            "{:?}",
            outcome.message
        );
    }
    assert_eq!(hashes(&dump), before);
    assert_eq!(entries(temp.path()), ["dump"]);
}

#[test]
fn a_new_report_inside_the_dump_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let dump = copy_fixture("3.12/shop-plain", temp.path());
    let before = hashes(&dump);
    let outcome = import(
        &options(
            &dump,
            &temp.path().join("store.redb"),
            &dump.join("report.json"),
            true,
        ),
        Stage::Never,
    );
    assert_eq!(outcome.code, EXIT_USAGE);
    assert_eq!(hashes(&dump), before);
}

#[cfg(unix)]
#[test]
fn a_report_reaching_the_dump_through_a_symlink_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let dump = copy_fixture("3.12/shop-plain", temp.path());
    let before = hashes(&dump);
    let alias = temp.path().join("alias");
    std::os::unix::fs::symlink(&dump, &alias).unwrap();
    let outcome = import(
        &options(
            &dump,
            &temp.path().join("store.redb"),
            &alias.join("dump.json"),
            true,
        ),
        Stage::Never,
    );
    assert_eq!(outcome.code, EXIT_USAGE);
    assert_eq!(hashes(&dump), before);
}

#[test]
fn a_report_or_store_under_another_spelling_of_the_dump_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    if !folds_case(temp.path()) {
        return;
    }
    let dump = copy_fixture("3.12/shop-plain", temp.path());
    let before = hashes(&dump);
    let spelled = temp.path().join("DUMP");
    let report = options(
        &dump,
        &temp.path().join("store.redb"),
        &spelled.join("dump.json"),
        true,
    );
    assert_eq!(import(&report, Stage::Never).code, EXIT_USAGE);
    let mut store = options(
        &dump,
        &spelled.join("store.redb"),
        &temp.path().join("r.json"),
        false,
    );
    store.report = None;
    assert_eq!(import(&store, Stage::Never).code, EXIT_USAGE);
    assert_eq!(hashes(&dump), before);
    assert_eq!(entries(temp.path()), ["dump"]);
}

#[test]
fn a_report_naming_the_store_under_another_spelling_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let dump = copy_fixture("3.12/shop-plain", temp.path());
    let before = hashes(&dump);
    let output = temp.path().join("Store.redb");
    let report = temp.path().join("store.redb");
    let outcome = import(&options(&dump, &output, &report, false), Stage::Never);
    if folds_case(temp.path()) {
        assert_eq!(outcome.code, EXIT_USAGE);
        assert_eq!(entries(temp.path()), ["dump"]);
    } else {
        // Two distinct names: an ordinary import with its report.
        assert_eq!(outcome.code, EXIT_OK);
        assert_eq!(entries(temp.path()), ["Store.redb", "dump", "store.redb"]);
    }
    assert_eq!(hashes(&dump), before);
}

#[test]
fn an_ordinary_report_beside_the_store_is_published_and_the_store_reopens() {
    let temp = tempfile::tempdir().unwrap();
    let dump = copy_fixture("3.12/shop-plain", temp.path());
    let before = hashes(&dump);
    let output = temp.path().join("store.redb");
    let report_path = temp.path().join("report.json");
    let outcome = import(&options(&dump, &output, &report_path, false), Stage::Never);
    assert_eq!(outcome.code, EXIT_OK, "{:?}", outcome.message);
    assert_eq!(hashes(&dump), before);
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&report_path).unwrap()).unwrap();
    assert_eq!(report["status"], "published");
    assert_eq!(report["destination"], output.display().to_string());
    let backend = NativeBackend::open(&output).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let customers = runtime
        .block_on(cognigraph_core::GraphBackend::list_documents(
            &backend,
            "customers",
            None,
            None,
        ))
        .unwrap();
    assert!(!customers.is_empty());
}

#[test]
fn a_rejected_dump_still_refuses_a_report_inside_it() {
    let temp = tempfile::tempdir().unwrap();
    let dump = copy_fixture("3.12/broken-plain", temp.path());
    let before = hashes(&dump);
    let outcome = import(
        &options(
            &dump,
            &temp.path().join("b.redb"),
            &dump.join("dump.json"),
            false,
        ),
        Stage::Never,
    );
    assert_eq!(outcome.code, EXIT_USAGE);
    assert_eq!(hashes(&dump), before);
}

#[test]
fn a_report_in_a_directory_beneath_the_dump_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let dump = copy_fixture("3.12/shop-plain", temp.path());
    std::fs::create_dir(dump.join("nested")).unwrap();
    let outcome = import(
        &options(
            &dump,
            &temp.path().join("store.redb"),
            &dump.join("nested/report.json"),
            true,
        ),
        Stage::Never,
    );
    assert_eq!(outcome.code, EXIT_USAGE);
    assert!(entries(&dump.join("nested")).is_empty());
}

#[test]
fn a_report_naming_a_directory_is_refused_before_the_import() {
    let temp = tempfile::tempdir().unwrap();
    let dump = copy_fixture("3.12/shop-plain", temp.path());
    std::fs::create_dir(temp.path().join("reports")).unwrap();
    let outcome = import(
        &options(
            &dump,
            &temp.path().join("store.redb"),
            &temp.path().join("reports"),
            false,
        ),
        Stage::Never,
    );
    assert_eq!(outcome.code, EXIT_USAGE);
    assert_eq!(entries(temp.path()), ["dump", "reports"]);
}
