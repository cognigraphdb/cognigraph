//! Offline ArangoDB dump import into a new Native store.
//!
//! Implements docs/reference/arangodump-import.md and is qualified against
//! fixtures/arangodump with the same expectations as the reference reader
//! (scripts/arangodump_reader.ts). Nothing is ever written outside this
//! invocation's staging directory until publication links a finished store
//! to a path that did not exist.

mod doubles;
mod gzip;
mod input;
mod layout;
mod load;
mod names;
pub(crate) mod options;
pub(crate) mod publish;
mod records;
mod report;

use std::collections::BTreeSet;
use std::fs;

use serde_json::{Value, json};

use load::{Failure, Loader};
pub use options::Options;
use records::{Budget, Collection};
use report::{CollectionSummary, Constraint, NotCarried, Problem, Report};

pub const EXIT_OK: i32 = 0;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_REJECTED: i32 = 3;
pub const EXIT_FAILED: i32 = 4;
pub const EXIT_REPORT_FAILED: i32 = 5;

const IMPLICIT_INDEXES: [&str; 2] = ["primary", "edge"];
const UNIQUE_TYPES: [&str; 3] = ["persistent", "hash", "skiplist"];

/// Points where tests make the importer fail as a crash or disk error would.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum Stage {
    #[default]
    Never,
    Staged,
    /// Append to the source's dump.json after staging, as a concurrent writer would.
    ChangeSource,
    #[cfg(test)]
    ChangeLayout,
    #[cfg(test)]
    ReplaceMetadata(&'static str),
    #[cfg(test)]
    ReplaceEncryption,
    Verified,
    Report,
    /// Leave the staging directory behind after loading, as a killed run would.
    Abandon,
}

pub(crate) struct Outcome {
    pub code: i32,
    pub report: Option<Report>,
    pub message: Option<String>,
}

/// Run from `main`: prints the report and returns the process exit code.
pub fn run_cli(options: &Options) -> i32 {
    let outcome = import(options, Stage::Never);
    use std::io::Write;
    if let Some(message) = &outcome.message {
        let _ = writeln!(std::io::stderr().lock(), "error: {message}");
    }
    if let Some(report) = &outcome.report {
        let mut out = std::io::stdout().lock();
        let write = serde_json::to_writer_pretty(&mut out, report)
            .map_err(std::io::Error::other)
            .and_then(|_| out.write_all(b"\n"))
            .and_then(|_| out.flush());
        if let Err(error) = write {
            let _ = writeln!(
                std::io::stderr().lock(),
                "error: {}: write report to stdout: {error}",
                report.status
            );
            if outcome.code == EXIT_OK {
                return if options.dry_run {
                    EXIT_FAILED
                } else {
                    EXIT_REPORT_FAILED
                };
            }
        }
    }
    outcome.code
}

fn dispositions(
    name: &str,
    edge: bool,
    indexes: &[Value],
) -> Option<(Vec<Constraint>, Vec<NotCarried>)> {
    let mut names = std::collections::HashSet::new();
    let mut carried = Vec::new();
    let mut reported = Vec::new();
    for index in indexes {
        let kind = index
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if IMPLICIT_INDEXES.contains(&kind) {
            continue;
        }
        let unique = layout::flag(index, "unique");
        let listed = index
            .get("fields")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        if unique
            && UNIQUE_TYPES.contains(&kind)
            && (listed.is_empty()
                || listed
                    .iter()
                    .any(|field| field.as_str().is_some_and(|s| s.trim().is_empty())))
        {
            // An empty tuple or field cannot represent a declared unique constraint.
            return None;
        }
        let fields = listed
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        let plain = !fields.is_empty() && fields.iter().all(|f| !f.contains("[*]"));
        let label = index
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let reason = match (UNIQUE_TYPES.contains(&kind) && plain, unique, edge) {
            (true, true, true) => "edge_unique_unsupported",
            (true, true, false) => {
                let sparse = layout::flag(index, "sparse");
                // Native derives _vector and import drops _rev. Neither can
                // enforce a source constraint, even on an empty collection.
                if fields
                    .iter()
                    .any(|field| matches!(field.split('.').next(), Some("_vector" | "_rev")))
                {
                    return None;
                }
                let index_name = match index.get("name") {
                    None => format!("{}_unique", fields.join("_")),
                    Some(value) => value.as_str()?.to_owned(),
                };
                if matches!(index_name.as_str(), "" | "." | "..")
                    || index_name.contains(['/', '\0'])
                    || !names.insert(index_name.clone())
                {
                    return None;
                }
                carried.push(Constraint {
                    collection: name.to_string(),
                    name: index_name,
                    unique: true,
                    fields,
                    sparse,
                });
                continue;
            }
            (true, false, _) => "non_unique_index",
            _ => "unsupported_index_type",
        };
        reported.push(NotCarried {
            collection: Some(name.to_string()),
            kind: "index",
            detail: label,
            reason,
        });
    }
    Some((carried, reported))
}

fn metadata_not_carried(name: &str, parameters: &Value) -> Vec<NotCarried> {
    let mut reported = Vec::new();
    let item = |kind, detail: &str| NotCarried {
        collection: Some(name.to_string()),
        kind,
        detail: Some(detail.to_string()),
        reason: "unsupported_metadata",
    };
    if layout::flag(parameters, "schema") {
        reported.push(item("schema", "validation rule"));
    }
    if layout::flag(parameters, "computedValues") {
        reported.push(item("computed_values", "computedValues"));
    }
    let generator = parameters
        .pointer("/keyOptions/type")
        .and_then(Value::as_str)
        .unwrap_or("traditional");
    if generator != "traditional" {
        reported.push(item("key_generator", generator));
    }
    reported
}

fn finish(
    options: &Options,
    mut report: Report,
    code: i32,
    fail: Stage,
    message: Option<String>,
) -> Outcome {
    report.destination =
        (report.status == "published").then(|| options.output.display().to_string());
    let Some(path) = &options.report else {
        return Outcome {
            code,
            report: Some(report),
            message,
        };
    };
    let body = serde_json::to_vec_pretty(&report).unwrap_or_default();
    let written = if fail == Stage::Report {
        Err(std::io::Error::other("injected report failure"))
    } else {
        publish::write_report(path, &body)
    };
    match written {
        Ok(()) => Outcome {
            code,
            report: Some(report),
            message,
        },
        Err(e) if code == publish::EXIT_DURABILITY_UNCONFIRMED => Outcome {
            code,
            report: Some(report),
            message: Some(format!(
                "{} The report {} could not be written: {e}",
                message.unwrap_or_default(),
                path.display()
            )),
        },
        Err(e) if report.status == "published" => Outcome {
            code: EXIT_REPORT_FAILED,
            report: Some(report),
            message: Some(format!(
                "the store at {} is complete, but the report {} could not be written: {e}",
                options.output.display(),
                path.display()
            )),
        },
        Err(e) => Outcome {
            code: EXIT_FAILED,
            report: Some(report),
            message: Some(format!(
                "report {} could not be written: {e}",
                path.display()
            )),
        },
    }
}

fn failed(options: &Options, mut report: Report, fail: Stage, message: String) -> Outcome {
    report.status = "failed";
    finish(options, report, EXIT_FAILED, fail, Some(message))
}

pub(crate) fn import(options: &Options, fail: Stage) -> Outcome {
    if let Err(message) =
        publish::check_paths(&options.dump, &options.output, options.report.as_deref())
    {
        return Outcome {
            code: EXIT_USAGE,
            report: None,
            message: Some(message),
        };
    }
    let dump = options.dump.as_path();
    let mut report = Report::new(&dump.display().to_string(), options.dry_run);
    let layout = match layout::classify(dump, &options.limits) {
        Ok(layout) => layout,
        Err(problem) => return finish(options, report.reject(problem), EXIT_REJECTED, fail, None),
    };
    #[cfg(test)]
    match fail {
        Stage::ReplaceMetadata(bytes) => fs::write(dump.join("dump.json"), bytes).unwrap(),
        Stage::ReplaceEncryption => fs::write(dump.join("ENCRYPTION"), b"changed").unwrap(),
        _ => {}
    }
    report.ignored = layout.ignored.clone();
    report.files = match publish::fingerprint(dump, &layout.files) {
        Ok(files) => files,
        Err(e) => return failed(options, report, fail, format!("read dump: {e}")),
    };
    // Never combine an earlier database or encoding decision with a
    // fingerprint of replacement bytes, even if the second pass agrees.
    if !layout
        .interpreted
        .iter()
        .all(|file| report.files.contains(file))
    {
        return source_changed(options, report, fail);
    }
    report.database = layout
        .metadata
        .get("database")
        .and_then(Value::as_str)
        .map(str::to_string);
    for view in &layout.views {
        report.not_carried.push(NotCarried {
            collection: None,
            kind: "view",
            detail: Some(view.clone()),
            reason: "unsupported_metadata",
        });
    }
    let staging = match publish::Staging::create(&options.output) {
        Ok(staging) => staging,
        Err(e) => {
            return failed(
                options,
                report,
                fail,
                format!("create staging directory: {e}"),
            );
        }
    };
    let loader = match Loader::open(&staging.store()) {
        Ok(loader) => loader,
        Err(e) => return failed(options, report, fail, format!("open staging store: {e}")),
    };
    let envelope = layout::flag(&layout.metadata, "useEnvelope");
    let (mut loaded, mut failed_names, mut edges) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    let mut budget = Budget::default();
    for (stem, structure_file) in &layout.structures {
        let structure: Option<Value> = fs::read(dump.join(structure_file))
            .ok()
            .and_then(|bytes| input::parse(&bytes));
        let parsed = structure.as_ref().and_then(|s| {
            let parameters = s.get("parameters")?;
            let name = parameters.get("name")?.as_str()?;
            let edge = match parameters.get("type")?.as_f64()? {
                2.0 => false,
                3.0 => true,
                _ => return None,
            };
            Some((parameters, name, edge))
        });
        let Some((parameters, name, edge)) = parsed else {
            report
                .errors
                .push(Problem::new("corrupt_structure_file").file(structure_file));
            continue;
        };
        if name.starts_with('_') || layout::flag(parameters, "isSystem") {
            report
                .excluded
                .push(json!({"collection": name, "reason": "system_collection"}));
            continue;
        }
        if let Some(problem) = names::check(name) {
            report.errors.push(problem);
            // Edges into it are not reported again as unresolved.
            failed_names.insert(name.to_string());
            continue;
        }
        // File stems group parts, but parameters.name identifies the collection.
        // Even a refused structure may have staged part of its data.
        if loaded.contains(name) || failed_names.contains(name) {
            report.errors.push(
                Problem::new("duplicate_collection")
                    .collection(name)
                    .file(structure_file),
            );
            failed_names.insert(name.to_string());
            continue;
        }
        report
            .not_carried
            .extend(metadata_not_carried(name, parameters));
        let parts: Vec<String> = layout
            .data
            .get(stem)
            .into_iter()
            .flatten()
            .map(|(_, f)| f.clone())
            .collect();
        if parts.is_empty() && !layout.split() {
            report
                .errors
                .push(Problem::new("missing_data_file").collection(name));
            failed_names.insert(name.to_string());
            continue;
        }
        let indexes = structure
            .as_ref()
            .and_then(|s| s.get("indexes"))
            .and_then(Value::as_array);
        let Some((constraints, not_carried)) =
            dispositions(name, edge, indexes.map_or(&[][..], Vec::as_slice))
        else {
            report
                .errors
                .push(Problem::new("corrupt_structure_file").file(structure_file));
            failed_names.insert(name.to_string());
            continue;
        };
        let collection = Collection {
            name,
            edge,
            envelope,
        };
        match loader.load(
            dump,
            &parts,
            &collection,
            &constraints,
            &options.limits,
            &mut budget,
        ) {
            Ok(count) => {
                let kind = if edge { "edge" } else { "document" };
                report.collections.insert(
                    name.to_string(),
                    CollectionSummary {
                        kind,
                        documents: count,
                    },
                );
                report.not_carried.extend(not_carried);
                report.constraints.extend(constraints);
                loaded.insert(name.to_string());
                if edge {
                    edges.push(name.to_string());
                }
            }
            Err(Failure::Rejected(problem)) => {
                report.errors.push(problem);
                failed_names.insert(name.to_string());
            }
            Err(Failure::Internal(e)) => return failed(options, report, fail, e),
        }
    }
    match loader.resolve(&edges, &loaded, &failed_names) {
        Ok(problems) => report.errors.extend(problems),
        Err(Failure::Internal(e)) => return failed(options, report, fail, e),
        Err(Failure::Rejected(problem)) => report.errors.push(problem),
    }
    report.add_dropped_rev(budget.revisions);
    if !report.errors.is_empty() {
        report.status = "rejected";
        drop(loader);
        drop(staging);
        return finish(options, report, EXIT_REJECTED, fail, None);
    }
    if !report.collections.is_empty() && report.collections.values().all(|c| c.documents == 0) {
        report.warnings.push("no_documents");
    }
    if fail == Stage::Staged {
        return failed(
            options,
            report,
            fail,
            "injected failure after staging".into(),
        );
    }
    if fail == Stage::Abandon {
        let left = staging.dir.display().to_string();
        drop(loader);
        std::mem::forget(staging);
        return failed(options, report, fail, format!("abandoned staging {left}"));
    }
    if fail == Stage::ChangeSource {
        use std::io::Write;
        let _ = fs::OpenOptions::new()
            .append(true)
            .open(dump.join("dump.json"))
            .and_then(|mut f| f.write_all(b"\n"));
    }
    #[cfg(test)]
    if fail == Stage::ChangeLayout {
        fs::write(dump.join("extra.data.json"), b"{}").unwrap();
    }
    let unchanged = || {
        layout::entries(dump, &options.limits).is_ok_and(|names| {
            names
                .iter()
                .filter(|name| !name.starts_with('.'))
                .eq(&layout.files)
        })
    };
    if !unchanged() {
        return source_changed(options, report, fail);
    }
    match publish::fingerprint(dump, &layout.files) {
        Ok(again) if again == report.files && unchanged() => {}
        Ok(_) => return source_changed(options, report, fail),
        Err(e) => return failed(options, report, fail, format!("re-read dump: {e}")),
    }
    if options.dry_run {
        return finish(options, report, EXIT_OK, fail, None);
    }
    if fail == Stage::Verified {
        return failed(
            options,
            report,
            fail,
            "injected failure before publication".into(),
        );
    }
    let store = staging.store();
    drop(loader);
    let publication = publish::publish(&store, &options.output);
    drop(staging);
    let publication = match publication {
        Ok(outcome) => outcome,
        Err(e) => {
            return failed(
                options,
                report,
                fail,
                format!("publish {}: {e}", options.output.display()),
            );
        }
    };
    report.status = "published";
    match publication {
        publish::Publication::Durable => finish(options, report, EXIT_OK, fail, None),
        publish::Publication::Unconfirmed(error) => {
            report.warnings.push("durability_unconfirmed");
            finish(
                options,
                report,
                publish::EXIT_DURABILITY_UNCONFIRMED,
                fail,
                Some(publish::sync_warning(&options.output, &error)),
            )
        }
    }
}

fn source_changed(options: &Options, mut report: Report, fail: Stage) -> Outcome {
    report.errors.push(Problem::new("source_changed"));
    failed(
        options,
        report,
        fail,
        "the dump changed during the import".into(),
    )
}

#[cfg(test)]
#[path = "fixtures_tests.rs"]
mod fixtures_tests;

#[cfg(test)]
#[path = "publication_tests.rs"]
mod publication_tests;

#[cfg(test)]
mod source_tests;

#[cfg(test)]
#[path = "staging_tests.rs"]
mod staging_tests;

#[cfg(test)]
#[path = "resolution_tests.rs"]
mod resolution_tests;

#[cfg(test)]
#[path = "report_paths_tests.rs"]
mod report_paths_tests;

#[cfg(test)]
#[path = "report_name_tests.rs"]
mod report_name_tests;

#[cfg(test)]
#[path = "names_import_tests.rs"]
mod names_import_tests;
