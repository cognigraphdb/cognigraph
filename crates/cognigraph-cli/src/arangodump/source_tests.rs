//! The bytes that decide how to interpret the dump must match its report.
use super::*;
use std::path::Path;

fn run_fixture(dry_run: bool, stage: Stage, prepare: impl FnOnce(&Path)) -> Outcome {
    let dir = tempfile::tempdir().unwrap();
    let dump = dir.path().join("dump");
    fs::create_dir(&dump).unwrap();
    for file in fs::read_dir(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/arangodump/3.12/shop-plain"),
    )
    .unwrap()
    {
        let file = file.unwrap();
        fs::copy(file.path(), dump.join(file.file_name())).unwrap();
    }
    prepare(&dump);
    let output = dir.path().join("new.redb");
    let run = Options {
        dump,
        output: output.clone(),
        dry_run,
        report: None,
        limits: Default::default(),
    };
    let result = import(&run, stage);
    assert_eq!(output.exists(), !dry_run && result.code == EXIT_OK);
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        1 + usize::from(output.exists())
    );
    result
}

#[test]
fn hidden_regular_files_are_ignored_before_suffix_detection() {
    let hidden = [
        ".catalog.view.json",
        ".hidden",
        ".x_00000000000000000000000000000000.data.json",
        ".x_00000000000000000000000000000000.structure.json",
    ];
    for dry in [true, false] {
        let result = run_fixture(dry, Stage::Never, |dump| {
            for name in hidden {
                fs::write(dump.join(name), b"invalid").unwrap();
            }
        });
        let report = result.report.unwrap();
        assert_eq!(result.code, EXIT_OK, "{:?}", report.errors);
        assert_eq!(report.ignored, hidden);
        assert!(report.files.iter().all(|f| !f.path.starts_with('.')));
        assert_eq!(report.status, if dry { "accepted" } else { "published" });
    }
}

#[test]
fn hidden_vpack_is_ignored_but_directories_and_links_are_still_checked() {
    let name = ".x_00000000000000000000000000000000.data.vpack.gz";
    for dry in [true, false] {
        let result = run_fixture(dry, Stage::Never, |dump| {
            fs::write(dump.join(name), b"invalid").unwrap()
        });
        assert_eq!(result.code, EXIT_OK);
        assert_eq!(result.report.unwrap().ignored, [name]);
        let dir = run_fixture(dry, Stage::Never, |dump| {
            fs::create_dir(dump.join(name)).unwrap()
        });
        assert_eq!(dir.report.unwrap().errors[0].code, "unknown_layout");
        #[cfg(unix)]
        {
            let link = run_fixture(dry, Stage::Never, |dump| {
                std::os::unix::fs::symlink("dump.json", dump.join(name)).unwrap()
            });
            assert_eq!(link.report.unwrap().errors[0].code, "unsafe_path");
        }
    }
}

#[test]
fn metadata_changed_before_first_fingerprint_is_not_accepted() {
    for stage in [
        Stage::ReplaceMetadata(r#"{"database":"new","useVPack":true}"#),
        Stage::ReplaceMetadata(r#"{"database":"shop","useEnvelope":true}"#),
        Stage::ReplaceEncryption,
    ] {
        for dry in [true, false] {
            let result = run_fixture(dry, stage, |_| {});
            assert_eq!(result.code, EXIT_FAILED, "{stage:?}");
            let report = result.report.unwrap();
            assert_eq!(report.errors[0].code, "source_changed");
            assert_eq!(report.status, "failed");
            assert!(report.destination.is_none());
        }
    }
}
