//! Shared raw input cases preserve number spellings and escape sequences.
use super::{cli, import};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

fn collection(dump: &Path, name: &str, structure: &str, data: &str) -> String {
    let stem = format!("{name}_{}", "1".repeat(32));
    let file = format!("{stem}.data.json");
    fs::write(dump.join(format!("{stem}.structure.json")), structure).unwrap();
    fs::write(dump.join(&file), data).unwrap();
    file
}

fn nested(depth: u64) -> String {
    let count = depth as usize - 1;
    format!("{}1{}", "[".repeat(count), "]".repeat(count))
}

#[test]
fn shared_raw_inputs() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../dump_input.json")).unwrap();
    for case in cases {
        let temp = tempfile::tempdir().unwrap();
        let dump = temp.path().join("dump");
        fs::create_dir(&dump).unwrap();
        let mut metadata = case["metadata"].as_str().unwrap_or("{}").to_string();
        if let Some(depth) = case["metadataDepth"].as_u64() {
            metadata = format!(r#"{{"unused":{}}}"#, nested(depth));
        }
        fs::write(dump.join("dump.json"), metadata).unwrap();
        let mut structure = json!({"parameters":{"name":"items","type":2}});
        if let Some(field) = case.get("field") {
            structure["indexes"] = json!([{"type":"persistent","unique":true,"fields":[field]}]);
        }
        let mut structure = structure.to_string();
        if let Some(depth) = case["structureDepth"].as_u64() {
            structure.pop();
            structure.push_str(&format!(r#","unused":{}}}"#, nested(depth)));
        }
        let rows: Vec<&str> = match case["rows"].as_array() {
            Some(lines) => lines.iter().map(|line| line.as_str().unwrap()).collect(),
            None => vec![r#"{"_key":"a"}"#],
        };
        let file = collection(
            &dump,
            "items",
            case["structure"].as_str().unwrap_or(&structure),
            &rows.join("\n"),
        );
        let dest = temp.path().join("store.redb");
        let error = case["error"].as_str();
        for args in [&["--dry-run"][..], &[]] {
            let out = import(&dump, &dest, args);
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(
                out.status.code(),
                Some(if error.is_some() { 3 } else { 0 }),
                "{case}: {report}"
            );
            assert_eq!(dest.exists(), error.is_none() && args.is_empty(), "{case}");
            assert_eq!(
                report["errors"][0]["code"].as_str(),
                error,
                "{case}: {report}"
            );
            if error == Some("corrupt_data_file") {
                assert_eq!(report["errors"][0]["file"], file);
                assert_eq!(
                    report["errors"][0]["line"],
                    case["line"].as_u64().unwrap_or(1)
                );
            }
        }
        if error.is_none() {
            for row in rows.into_iter().filter(|row| !row.trim().is_empty()) {
                let mut expected: Value = serde_json::from_str(row).unwrap();
                let key = expected["_key"].as_str().unwrap().to_string();
                if let Some(stored) = case["stored"].get(&key) {
                    expected["n"] = stored.clone();
                }
                let output = temp.path().join(format!("{key}.json"));
                let run = cli()
                    .args(["store", "export-row"])
                    .arg(&dest)
                    .args(["items", &key, "--out"])
                    .arg(&output)
                    .output()
                    .unwrap();
                assert!(run.status.success(), "{case}");
                let actual: Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
                expected["_id"] = json!(format!("items/{key}"));
                assert_eq!(actual.to_string(), expected.to_string(), "{case}");
            }
        }
    }
}

#[test]
fn refusal_stops_charging_at_the_offending_row() {
    for prior in [1, 999, 1000, 1001] {
        let temp = tempfile::tempdir().unwrap();
        let dump = temp.path().join("dump");
        fs::create_dir(&dump).unwrap();
        fs::write(dump.join("dump.json"), "{}").unwrap();
        let row =
            |i: usize, n: usize| format!("{{\"_key\":\"d{i}\",\"n\":{n},\"_rev\":\"rev{i}\"}}\n");
        let mut data = (0..prior).map(|i| row(i, i)).collect::<String>();
        data.push_str(&row(prior, 0));
        let next = row(0, 3);
        let budget = data.len() + next.len();
        data.push_str(&row(prior + 1, prior + 1));
        collection(
            &dump,
            "items",
            r#"{"parameters":{"name":"items","type":2},"indexes":[{"type":"persistent","unique":true,"fields":["n"]}]}"#,
            &data,
        );
        collection(
            &dump,
            "next",
            r#"{"parameters":{"name":"next","type":2}}"#,
            &next,
        );
        let dest = temp.path().join("store.redb");
        for enough in [true, false] {
            for preview in [true, false] {
                let limit = (budget - usize::from(!enough)).to_string();
                let mut args = vec!["--max-expanded-bytes", &limit];
                if preview {
                    args.push("--dry-run");
                }
                let out = import(&dump, &dest, &args);
                let report: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(out.status.code(), Some(3), "{report}");
                assert!(!dest.exists());
                let errors = report["errors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| e["code"].as_str().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(
                    errors,
                    if enough {
                        vec!["unique_violation"]
                    } else {
                        vec!["unique_violation", "dump_too_large"]
                    },
                    "{report}"
                );
                assert_eq!(report["errors"][0]["key"], format!("d{prior}"));
                assert_eq!(report["collections"]["next"]["documents"] == 1, enough);
                assert_eq!(report["dropped"]["_rev"], prior + usize::from(enough));
            }
        }
    }
}

#[test]
fn oversized_input_stops_one_byte_over_the_record_limit() {
    let temp = tempfile::tempdir().unwrap();
    let dump = temp.path().join("dump");
    fs::create_dir(&dump).unwrap();
    fs::write(dump.join("dump.json"), "{}").unwrap();
    let next = "{\"_key\":\"ok\",\"_rev\":1}\n";
    collection(
        &dump,
        "items",
        r#"{"parameters":{"name":"items","type":2}}"#,
        &json!({"_key":"z".repeat(100)}).to_string(),
    );
    collection(
        &dump,
        "next",
        r#"{"parameters":{"name":"next","type":2}}"#,
        next,
    );
    let dest = temp.path().join("store.redb");
    for enough in [true, false] {
        let limit = (33 + next.len() - usize::from(!enough)).to_string();
        let out = import(
            &dump,
            &dest,
            &["--max-record-bytes", "32", "--max-expanded-bytes", &limit],
        );
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(3), "{report}");
        assert!(!dest.exists());
        let errors = report["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["code"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            errors,
            if enough {
                vec!["record_too_large"]
            } else {
                vec!["record_too_large", "dump_too_large"]
            },
            "{report}"
        );
        assert_eq!(report["dropped"]["_rev"], usize::from(enough));
    }
}
