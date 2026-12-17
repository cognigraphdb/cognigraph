//! The dump importer through the real binary: exit codes, stdout report, and a process
//! killed mid-import never exposes a store at the destination.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cognigraph"));
    command
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN");
    command
}

#[cfg(unix)]
#[test]
fn closed_stdout_does_not_hide_publication() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let temp = tempfile::tempdir().unwrap();
    let dest = temp.path().join("store.redb");
    let result = cli()
        .args(["import", "--from-arangodump"])
        .arg(fixture("3.12/shop-plain"))
        .arg("--output")
        .arg(&dest)
        .stdout(writer)
        .output()
        .unwrap();
    assert!(dest.is_file());
    assert_eq!(result.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&result.stderr).contains("published"));
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/arangodump")
        .join(name)
}

fn import(dump: &Path, output: &Path, extra: &[&str]) -> std::process::Output {
    cli()
        .args(["import", "--from-arangodump"])
        .arg(dump)
        .arg("--output")
        .arg(output)
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn staging_leaves_room_for_a_full_length_store_name() {
    let dump = fixture("3.11/shop-gzip");
    for name in [
        "short.redb".to_string(),
        format!("{}.redb", "s".repeat(250)),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join(name);
        let dry = import(&dump, &output, &["--dry-run"]);
        assert_eq!(
            dry.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&dry.stderr)
        );
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
        let published = import(&dump, &output, &[]);
        assert_eq!(
            published.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&published.stderr)
        );
        let bytes = std::fs::read(&output).unwrap();
        assert!(!bytes.is_empty());
        assert_eq!(import(&dump, &output, &[]).status.code(), Some(2));
        assert!(std::fs::read(&output).unwrap() == bytes);
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}

#[test]
fn exit_codes_and_the_stdout_report() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("store.redb");
    let accepted = import(&fixture("3.11/shop-gzip"), &output, &[]);
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&accepted.stdout).unwrap();
    assert_eq!(report["status"], "published");
    assert!(output.is_file());

    let again = import(&fixture("3.11/shop-gzip"), &output, &[]);
    assert_eq!(again.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&again.stderr).contains("already exists"));

    let rejected = import(
        &fixture("3.12/broken-plain"),
        &temp.path().join("b.redb"),
        &[],
    );
    assert_eq!(rejected.status.code(), Some(3));
    let report: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert_eq!(report["errors"].as_array().unwrap().len(), 5);

    let dry = import(
        &fixture("3.12/vpack"),
        &temp.path().join("v.redb"),
        &["--dry-run"],
    );
    assert_eq!(dry.status.code(), Some(3));
    let usage = cli()
        .args(["import", "--from-arangodump", "x"])
        .output()
        .unwrap();
    assert_eq!(usage.status.code(), Some(2));
    let mut names: Vec<_> = std::fs::read_dir(temp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["store.redb"]);
}

fn big_dump(root: &Path, count: usize) -> PathBuf {
    let dump = root.join("big");
    std::fs::create_dir(&dump).unwrap();
    std::fs::write(dump.join("dump.json"), r#"{"database":"big"}"#).unwrap();
    std::fs::write(
        dump.join("items_22222222222222222222222222222222.structure.json"),
        r#"{"parameters":{"name":"items","type":2},"indexes":[]}"#,
    )
    .unwrap();
    let mut data = std::io::BufWriter::new(
        std::fs::File::create(dump.join("items_22222222222222222222222222222222.data.json"))
            .unwrap(),
    );
    for i in 0..count {
        writeln!(
            data,
            r#"{{"_key":"i{i}","payload":"{}","n":{i}}}"#,
            "x".repeat(64)
        )
        .unwrap();
    }
    dump
}

#[cfg(unix)]
#[test]
fn a_process_killed_mid_import_never_exposes_a_store() {
    let temp = tempfile::tempdir().unwrap();
    let dump = big_dump(temp.path(), 400_000);
    let output = temp.path().join("store.redb");
    let mut child = cli()
        .args(["import", "--from-arangodump"])
        .arg(&dump)
        .arg("--output")
        .arg(&output)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Wait until the staging store holds data, then kill without warning.
    let deadline = Instant::now() + Duration::from_secs(60);
    let staging = loop {
        let found = std::fs::read_dir(temp.path()).unwrap().find_map(|e| {
            let path = e.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with(".cg-import-").then_some(path)
        });
        if let Some(dir) = found
            && std::fs::metadata(dir.join("store.redb")).is_ok_and(|m| m.len() > 4 << 20)
        {
            break dir;
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "import finished before it could be interrupted"
        );
        assert!(Instant::now() < deadline, "staging never grew");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!output.exists());
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!output.exists(), "a killed import exposed a store");
    assert!(
        staging.exists(),
        "a killed run leaves only its own staging directory"
    );

    // A new run is not blocked by the leftover and publishes the full store.
    let rerun = import(&dump, &output, &["--max-expanded-bytes", "1000000000"]);
    assert_eq!(
        rerun.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&rerun.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&rerun.stdout).unwrap();
    assert_eq!(report["collections"]["items"]["documents"], 400_000);
    assert!(
        staging.exists(),
        "the importer never deletes another run's staging"
    );
}

#[test]
fn imported_doubles_keep_every_digit() {
    let doubles = include_str!("../../../fixtures/doubles.json").trim();
    let temp = tempfile::tempdir().unwrap();
    let dump = temp.path().join("doubles");
    std::fs::create_dir(&dump).unwrap();
    std::fs::write(dump.join("dump.json"), r#"{"database":"doubles"}"#).unwrap();
    std::fs::write(
        dump.join("m_33333333333333333333333333333333.structure.json"),
        r#"{"parameters":{"name":"m","type":2},"indexes":[]}"#,
    )
    .unwrap();
    std::fs::write(
        dump.join("m_33333333333333333333333333333333.data.json"),
        format!("{{\"_key\":\"f\",\"values\":{doubles}}}\n"),
    )
    .unwrap();
    let output = temp.path().join("store.redb");
    let imported = import(&dump, &output, &[]);
    assert_eq!(
        imported.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let stored = tokio::runtime::Runtime::new().unwrap().block_on(async {
        use cognigraph_core::GraphBackend;
        let backend = cognigraph_native::NativeBackend::open(&output).unwrap();
        backend.get_document("m", "f").await.unwrap().unwrap()
    });
    assert_eq!(serde_json::to_string(&stored["values"]).unwrap(), doubles);
}

/// Each file of a directory with its bytes, to compare a dump before and after.
fn contents(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read(e.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

fn copy_dump(name: &str, into: &Path) -> PathBuf {
    let target = into.join("dump");
    std::fs::create_dir(&target).unwrap();
    for entry in std::fs::read_dir(fixture(name)).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
    }
    target
}

#[test]
fn a_report_is_never_published_over_the_dump_or_the_store() {
    let temp = tempfile::tempdir().unwrap();
    let dump = copy_dump("3.12/shop-plain", temp.path());
    let before = contents(&dump);
    let report_in_dump = dump.join("dump.json");
    let dry = import(
        &dump,
        &temp.path().join("store.redb"),
        &["--dry-run", "--report", report_in_dump.to_str().unwrap()],
    );
    assert_eq!(
        dry.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert_eq!(contents(&dump), before);

    // On a filesystem that folds case these name one file.
    let probe = temp.path().join("CaseProbe");
    std::fs::write(&probe, b"").unwrap();
    let folds = temp.path().join("caseprobe").exists();
    std::fs::remove_file(probe).unwrap();
    let store = temp.path().join("Store.redb");
    let alias = temp.path().join("store.redb");
    let published = import(&dump, &store, &["--report", alias.to_str().unwrap()]);
    if folds {
        assert_eq!(published.status.code(), Some(2));
        assert!(!store.exists());
    } else {
        assert_eq!(published.status.code(), Some(0));
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&alias).unwrap()).unwrap();
        assert_eq!(report["status"], "published");
        assert!(cognigraph_native::NativeBackend::open(&store).is_ok());
    }
    assert_eq!(contents(&dump), before);

    let ordinary = temp.path().join("report.json");
    let output = temp.path().join("ordinary.redb");
    let published = import(&dump, &output, &["--report", ordinary.to_str().unwrap()]);
    assert_eq!(published.status.code(), Some(0));
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&ordinary).unwrap()).unwrap();
    assert_eq!(report["status"], "published");
    assert!(cognigraph_native::NativeBackend::open(&output).is_ok());
    assert_eq!(contents(&dump), before);
}

#[cfg(unix)]
#[test]
fn closed_stdout_during_preview_is_a_prepublication_failure() {
    for file in [false, true] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("store.redb");
        let report = temp.path().join("report.json");
        let mut command = cli();
        command
            .args(["import", "--from-arangodump"])
            .arg(fixture("3.12/shop-plain"))
            .arg("--output")
            .arg(&dest)
            .arg("--dry-run");
        if file {
            command.arg("--report").arg(&report);
        }
        let result = command.stdout(writer).output().unwrap();
        assert_eq!(result.status.code(), Some(4));
        assert!(!dest.exists());
        assert_eq!(report.exists(), file);
        assert!(String::from_utf8_lossy(&result.stderr).contains("write report to stdout"));
    }
}

#[test]
fn maximum_record_size_preserves_all_rows() {
    for size in [u64::MAX, u64::MAX - 1] {
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("store.redb");
        let size = size.to_string();
        let mut args = vec!["--max-record-bytes", size.as_str(), "--dry-run"];
        for publish in [false, true] {
            if publish {
                args.pop();
            }
            let out = import(&fixture("3.12/shop-plain"), &dest, &args);
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let rows: u64 = report["collections"]
                .as_object()
                .unwrap()
                .values()
                .map(|c| c["documents"].as_u64().unwrap())
                .sum();
            assert_eq!(rows, 14);
            assert_eq!(dest.exists(), publish);
        }
    }
}

#[test]
fn numeric_envelope_markers_and_dump_flags_follow_the_reference_reader() {
    for vpack in [0, 1] {
        let temp = tempfile::tempdir().unwrap();
        let dump = copy_dump("3.11/shop-envelope", temp.path());
        let structure = std::fs::read_dir(&dump)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("customers_")
                    && p.to_string_lossy().ends_with(".structure.json")
            })
            .unwrap();
        let original = std::fs::read_to_string(&structure).unwrap();
        std::fs::write(
            &structure,
            original
                .replace(r#""unique":true"#, r#""unique":1"#)
                .replace(r#""sparse":true"#, r#""sparse":1"#)
                .replace(r#""type":2,"#, r#""type":2.0,"#),
        )
        .unwrap();
        let meta = dump.join("dump.json");
        let mut metadata: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&meta).unwrap()).unwrap();
        metadata["useVPack"] = vpack.into();
        metadata["useEnvelope"] = 1.into();
        std::fs::write(meta, metadata.to_string()).unwrap();
        let path = std::fs::read_dir(&dump)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.to_string_lossy().ends_with(".data.json") && p.metadata().unwrap().len() > 0
            })
            .unwrap();
        let original = std::fs::read_to_string(&path).unwrap();
        let decimal = original.replace("2300,", "2300.0,");
        assert_ne!(original, decimal);
        std::fs::write(path, decimal).unwrap();
        let dest = temp.path().join("store.redb");
        for args in [&["--dry-run"][..], &[]] {
            let result = import(&dump, &dest, args);
            assert_eq!(
                result.status.code(),
                Some(if vpack == 0 { 0 } else { 3 }),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            if vpack == 0 {
                let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
                let carried = report["constraints"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|index| index["collection"] == "customers")
                    .collect::<Vec<_>>();
                assert_eq!(carried.len(), 2);
                assert!(carried.iter().any(|index| index["sparse"] == true));
            }
            assert_eq!(dest.exists(), vpack == 0 && args.is_empty());
        }
    }
}

#[test]
fn dump_structure_types_and_unique_field_lists_are_checked_before_publication() {
    use serde_json::json;
    for (name, kind, fields, accept) in [
        ("customers", json!("2"), json!(["email"]), false),
        ("empty_edges", json!("3"), json!(["email"]), false),
        ("customers", json!(2), json!([]), false),
        ("customers", json!(2), json!([" "]), false),
        ("customers", json!(2.0), json!(["email"]), true),
        ("empty_edges", json!(3.0), json!(["email"]), true),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let dump = copy_dump("3.12/shop-plain", temp.path());
        let file = std::fs::read_dir(&dump)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&format!("{name}_"))
                    && p.to_string_lossy().ends_with(".structure.json")
            })
            .unwrap();
        let mut structure: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        structure["parameters"]["type"] = kind;
        if name == "customers" {
            structure["indexes"][0]["fields"] = fields;
        }
        std::fs::write(&file, structure.to_string()).unwrap();
        let dest = temp.path().join("store.redb");
        for args in [&["--dry-run"][..], &[]] {
            let out = import(&dump, &dest, args);
            assert_eq!(out.status.code(), Some(if accept { 0 } else { 3 }));
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            if !accept {
                assert_eq!(report["errors"][0]["code"], "corrupt_structure_file");
            }
            assert_eq!(dest.exists(), accept && args.is_empty());
        }
    }
}
