//! Staging privacy and placement: staging is readable only by its owner and
//! sits beside `--output` for a dry run as for an import, the published
//! store gets the mode of any new file, and `--report` cannot name the store
//! through another spelling of its path.

use super::*;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/arangodump")
        .join(name)
}

fn options(output: &Path) -> Options {
    Options {
        dump: fixture("3.12/shop-gzip"),
        output: output.to_path_buf(),
        dry_run: false,
        report: None,
        limits: Default::default(),
    }
}

/// Runs to the abandon point and returns the staging directory left behind.
/// The caller removes it.
fn abandoned(run: &Options) -> PathBuf {
    let outcome = import(run, Stage::Abandon);
    assert_eq!(outcome.code, EXIT_FAILED);
    let message = outcome
        .message
        .expect("the abandon stage names its staging");
    PathBuf::from(message.strip_prefix("abandoned staging ").unwrap())
}

struct Leftover(PathBuf);

impl Drop for Leftover {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_dry_run_stages_beside_the_store_not_in_the_shared_temp_directory() {
    let temp = tempfile::tempdir().unwrap();
    let mut dry = options(&temp.path().join("store.redb"));
    dry.dry_run = true;
    let left = Leftover(abandoned(&dry));
    assert_eq!(
        left.0.parent().unwrap().canonicalize().unwrap(),
        temp.path().canonicalize().unwrap(),
        "a dry run stages where the import would"
    );
    assert!(left.0.join("store.redb").is_file());
}

#[test]
fn a_completed_dry_run_leaves_only_its_report() {
    let temp = tempfile::tempdir().unwrap();
    let mut dry = options(&temp.path().join("store.redb"));
    dry.dry_run = true;
    dry.report = Some(temp.path().join("report.json"));
    assert_eq!(import(&dry, Stage::Never).code, EXIT_OK);
    let names: Vec<_> = std::fs::read_dir(temp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["report.json"]);
}

#[cfg(unix)]
mod modes {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn abandoned_staging_is_readable_only_by_its_owner() {
        for dry_run in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut run = options(&temp.path().join("store.redb"));
            run.dry_run = dry_run;
            let left = Leftover(abandoned(&run));
            assert_eq!(mode(&left.0), 0o700, "staging directory, dry run {dry_run}");
            assert_eq!(
                mode(&left.0.join("store.redb")),
                0o600,
                "staging store, dry run {dry_run}"
            );
        }
    }

    #[test]
    fn the_published_store_gets_the_mode_of_any_new_file() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("store.redb");
        assert_eq!(import(&options(&output), Stage::Never).code, EXIT_OK);
        let probe = temp.path().join("probe");
        std::fs::File::create(&probe).unwrap();
        assert_eq!(mode(&output), mode(&probe));
    }

    #[test]
    fn a_report_through_a_symlinked_directory_cannot_name_the_store() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("store.redb");
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(temp.path(), &link).unwrap();
        let mut run = options(&output);
        run.report = Some(link.join("store.redb"));
        assert_eq!(import(&run, Stage::Never).code, EXIT_USAGE);
        assert!(!output.exists());
    }
}

#[test]
fn a_report_naming_the_store_through_another_spelling_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("sub")).unwrap();
    let output = temp.path().join("store.redb");
    let mut run = options(&output);
    run.report = Some(temp.path().join("sub").join("..").join("store.redb"));
    let outcome = import(&run, Stage::Never);
    assert_eq!(outcome.code, EXIT_USAGE);
    assert!(
        outcome
            .message
            .unwrap()
            .contains("--report and --output must differ")
    );
    assert!(!output.exists());
}

#[test]
fn a_report_beside_the_store_under_another_name_is_accepted() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("store.redb");
    let mut run = options(&output);
    run.report = Some(temp.path().join("sub").join("..").join("report.json"));
    std::fs::create_dir(temp.path().join("sub")).unwrap();
    assert_eq!(import(&run, Stage::Never).code, EXIT_OK);
    assert!(output.is_file() && temp.path().join("report.json").is_file());
}
