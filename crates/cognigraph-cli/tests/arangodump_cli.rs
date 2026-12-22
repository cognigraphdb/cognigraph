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
fn closed_stdout() -> Stdio {
    use std::net::Shutdown;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    // Force EPIPE even if a concurrent process still holds a copy of the
    // read end. Dropping our reader alone can leave a small report writable.
    let (_reader, writer) = UnixStream::pair().unwrap();
    writer.shutdown(Shutdown::Write).unwrap();
    Stdio::from(OwnedFd::from(writer))
}

#[cfg(unix)]
#[test]
fn closed_stdout_does_not_hide_publication() {
    let temp = tempfile::tempdir().unwrap();
    let dest = temp.path().join("store.redb");
    let result = cli()
        .args(["import", "--from-arangodump"])
        .arg(fixture("3.12/shop-plain"))
        .arg("--output")
        .arg(&dest)
        .stdout(closed_stdout())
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
        let result = command.stdout(closed_stdout()).output().unwrap();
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

#[test]
fn dump_metadata_matches_the_reference_before_publication() {
    use serde_json::{Value, json};
    let cases: Vec<Value> = serde_json::from_str(include_str!("dump_metadata.json")).unwrap();
    let mut failures = Vec::new();
    let reader = tokio::runtime::Runtime::new().unwrap();
    for case in cases {
        let temp = tempfile::tempdir().unwrap();
        let dump = copy_dump("3.12/shop-plain", temp.path());
        let name = case["collection"].as_str().unwrap();
        let file = |suffix: &str| {
            std::fs::read_dir(&dump)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| {
                    let f = p.file_name().unwrap().to_string_lossy();
                    f.starts_with(&format!("{name}_")) && f.ends_with(suffix)
                })
                .unwrap()
        };
        if let Some(field) = case.get("field") {
            let path = file(".structure.json");
            let mut structure: Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let mut index = json!({"type":"persistent","fields":[field],"unique":true,"sparse":case["sparse"]==true});
            if let Some(label) = case.get("name") {
                index["name"] = label.clone();
            }
            structure["indexes"] = json!([index]);
            if let Some(fields) = case.get("second") {
                structure["indexes"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type":"persistent","fields":fields,"unique":true}));
            }
            std::fs::write(path, structure.to_string()).unwrap();
        }
        if case.get("row").is_some() || case["omitId"] == true {
            let path = file(".data.json");
            let data = std::fs::read_to_string(&path)
                .unwrap()
                .lines()
                .map(|line| {
                    let mut row: Value = serde_json::from_str(line).unwrap();
                    let fields = row.as_object_mut().unwrap();
                    if let Some(extra) = case["row"].as_object() {
                        fields.extend(extra.clone());
                    }
                    if case["omitId"] == true {
                        fields.remove("_id");
                    }
                    row.to_string()
                })
                .collect::<Vec<_>>()
                .join("\n");
            std::fs::write(path, format!("{data}\n")).unwrap();
        }
        let dest = temp.path().join("store.redb");
        for args in [&["--dry-run"][..], &[]] {
            let out = import(&dump, &dest, args);
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            let error = case["error"].as_str();
            if out.status.code() != Some(if error.is_some() { 3 } else { 0 })
                || report["errors"][0]["code"].as_str() != error
                || dest.exists() != (error.is_none() && args.is_empty())
            {
                failures.push(format!(
                    "{case} {args:?}: {} {}",
                    out.status, report["errors"]
                ));
            } else if error.is_none()
                && let Some(field) = case["field"].as_str()
            {
                let generated = format!("{field}_unique");
                let label = case["name"].as_str().unwrap_or(&generated);
                assert!(
                    report["constraints"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|c| c["collection"] == name && c["name"] == label),
                    "{case}"
                );
            }
            if error.is_none() && args.is_empty() && dest.exists() {
                reader.block_on(async {
                    use cognigraph_core::GraphBackend;
                    let backend = cognigraph_native::NativeBackend::open(&dest).unwrap();
                    let row = backend.get_document(name, "c-1").await.unwrap().unwrap();
                    assert_eq!(row["_id"], "customers/c-1");
                    if let Some(extra) = case.get("row") {
                        assert_eq!(row["meta"], extra["meta"]);
                    }
                    if let Some(field) = case["field"].as_str() {
                        let generated = format!("{field}_unique");
                        let label = case["name"].as_str().unwrap_or(&generated);
                        let indexes = backend.list_indexes(name).await.unwrap();
                        assert!(
                            indexes.iter().any(|d| d.name.as_deref() == Some(label)
                                && d.unique
                                && d.sparse == (case["sparse"] == true)
                                && serde_json::to_value(&d.fields).unwrap() == json!([field])),
                            "{case}"
                        );
                    }
                });
            }
            if dest.exists() && !args.is_empty() {
                break;
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// Shared with the reference reader. Arrays hold one data file's lines, objects the structures.
#[test]
fn dump_collection_declarations_and_nested_paths() {
    use serde_json::{Value, json};

    let cases: Vec<Value> = serde_json::from_str(include_str!("dump_collections.json")).unwrap();
    for case in cases {
        let temp = tempfile::tempdir().unwrap();
        let dump = temp.path().join("dump");
        std::fs::create_dir(&dump).unwrap();
        std::fs::write(dump.join("dump.json"), "{}").unwrap();
        let mut rows = Vec::new();
        for (file, input) in case["files"].as_object().unwrap() {
            let text = if let Some(lines) = input.as_array() {
                rows.extend(lines.iter().cloned());
                lines
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                input.to_string()
            };
            std::fs::write(dump.join(file), text).unwrap();
        }
        let dest = temp.path().join("store.redb");
        let rejected = case.get("errors").is_some();
        for args in [&["--dry-run"][..], &[]] {
            let out = import(&dump, &dest, args);
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(
                out.status.code(),
                Some(if rejected { 3 } else { 0 }),
                "{case}: {report}"
            );
            assert_eq!(dest.exists(), !rejected && args.is_empty(), "{case}");
            if let Some(dropped) = case.get("dropped") {
                assert_eq!(report["dropped"]["_rev"], *dropped, "{case}");
            }
            if rejected {
                assert_eq!(report["status"], "rejected");
                assert_eq!(report["errors"], case["errors"], "{case}");
            } else {
                assert_eq!(
                    report["collections"]["items"]["documents"],
                    rows.len(),
                    "{case}"
                );
            }
        }
        if !rejected {
            for mut row in rows {
                let key = row["_key"].as_str().unwrap();
                let path = temp.path().join(format!("{key}.json"));
                let result = cli()
                    .args(["store", "export-row"])
                    .arg(&dest)
                    .args(["items", key, "--out"])
                    .arg(&path)
                    .output()
                    .unwrap();
                assert!(result.status.success(), "{case}");
                let actual: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                row["_id"] = json!(format!("items/{key}"));
                assert_eq!(actual, row, "{case}");
            }
        }
    }
}

#[test]
fn dump_depth_counts_the_stored_document_only() {
    use serde_json::{Value, json};

    let temp = tempfile::tempdir().unwrap();
    let dump = copy_dump("3.11/shop-envelope", temp.path());
    let file = "empty_docs_f4e5b37e2e1fe8e452107c58da4424b0.data.json";
    let dest = temp.path().join("store.redb");
    let nested = |n: usize| format!("{}1.5{}", "[".repeat(n), "]".repeat(n));
    for (depth, error) in [
        (100, None),
        (101, Some("document_too_deep")),
        (126, Some("document_too_deep")),
        (127, Some("corrupt_data_file")), // Envelope pushes the input to 128.
    ] {
        let data = format!(
            r#"{{"_key":"row","_rev":{},"note":"a\u0000b","values":{}}}"#,
            nested(100),
            nested(depth - 1)
        );
        let input = format!("\n{{\"type\":2300,\"data\":{data}}}\n");
        std::fs::write(dump.join(file), input).unwrap();
        for args in [&["--dry-run"][..], &[]] {
            let out = import(&dump, &dest, args);
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(dest.exists(), error.is_none() && args.is_empty());
            if let Some(code) = error {
                assert_eq!(out.status.code(), Some(3), "depth {depth}: {report}");
                assert_eq!(report["status"], "rejected");
                assert_eq!(
                    report["errors"],
                    json!([{"code":code,"file":file,"line":2}])
                );
            } else {
                assert!(out.status.success(), "{report}");
            }
        }
        if error.is_none() {
            let path = temp.path().join("row.json");
            let out = cli()
                .args(["store", "export-row"])
                .arg(&dest)
                .args(["empty_docs", "row", "--out"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let actual: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            let mut expected: Value = serde_json::from_str(&data).unwrap();
            expected.as_object_mut().unwrap().remove("_rev");
            expected["_id"] = json!("empty_docs/row");
            assert_eq!(actual, expected);
            std::fs::remove_file(&dest).unwrap();
        }
    }
}

#[path = "arangodump_cli/input.rs"]
mod input;

#[path = "arangodump_cli/gzip.rs"]
mod gzip;
