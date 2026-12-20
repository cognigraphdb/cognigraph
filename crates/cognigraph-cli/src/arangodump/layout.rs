//! Classify a dump directory before any data is read (contract "Layout rules").

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::options::Limits;
use super::report::{Problem, SourceFile};
use sha2::{Digest, Sha256};

/// Sort decimal suffixes by significant length, then digits. None precedes
/// every numbered part, including zero. The full filename breaks numeric ties.
type PartNumber = Option<(usize, String)>;

#[derive(Debug, Default)]
pub(crate) struct Layout {
    pub metadata: Value,
    /// Fingerprints of the exact bytes interpreted before the main hash pass.
    pub interpreted: Vec<SourceFile>,
    /// Collection file stem (`<name>_<md5>`) to its structure file name.
    pub structures: BTreeMap<String, String>,
    /// Stem to its data files in part order.
    pub data: BTreeMap<String, Vec<(PartNumber, String)>>,
    pub views: Vec<String>,
    pub ignored: Vec<String>,
    /// Every file that is read, in name order.
    pub files: Vec<String>,
}

impl Layout {
    pub fn split(&self) -> bool {
        self.data.values().flatten().any(|(part, _)| part.is_some())
    }
}

fn stem(value: &str) -> bool {
    value.len() > 33
        && value.as_bytes()[value.len() - 33] == b'_'
        && value[value.len() - 32..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `(stem, part)` of a data file name with the given extension.
fn data_name(name: &str, extension: &str) -> Option<(String, PartNumber)> {
    let base = name.strip_suffix(".gz").unwrap_or(name);
    let prefix = base.strip_suffix(extension)?;
    if stem(prefix) {
        return Some((prefix.to_string(), None));
    }
    let (head, part) = prefix.rsplit_once('.')?;
    (stem(head) && !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())).then(|| {
        let digits = part.trim_start_matches('0');
        (head.to_string(), Some((digits.len(), digits.to_string())))
    })
}

/// Check paths on both scans, including hidden entries. Only regular files
/// can be ignored, and they still count towards the directory limit.
pub(super) fn entries(directory: &Path, limits: &Limits) -> Result<Vec<String>, Problem> {
    let mut entries: Vec<(String, PathBuf)> = fs::read_dir(directory)
        .map_err(|e| Problem::new("unknown_layout").detail(e.to_string()))?
        .map(|entry| entry.map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())))
        .collect::<Result<_, _>>()
        .map_err(|e| Problem::new("unknown_layout").detail(e.to_string()))?;
    entries.sort();
    if entries.len() > limits.max_files {
        return Err(Problem::new("dump_too_large").detail("file count"));
    }
    for (name, path) in &entries {
        let meta = fs::symlink_metadata(path).map_err(|e| {
            Problem::new("unknown_layout")
                .file(name)
                .detail(e.to_string())
        })?;
        if meta.file_type().is_symlink() {
            return Err(Problem::new("unsafe_path").file(name));
        }
        if meta.is_dir() {
            let code = if path.join("dump.json").exists() {
                "multiple_databases"
            } else {
                "unknown_layout"
            };
            return Err(Problem::new(code).file(name));
        }
        if !meta.is_file() {
            return Err(Problem::new("unknown_layout").file(name));
        }
    }
    Ok(entries.into_iter().map(|(name, _)| name).collect())
}

fn interpreted(path: &str, bytes: &[u8]) -> SourceFile {
    SourceFile {
        path: path.to_owned(),
        bytes: bytes.len() as u64,
        sha256: Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    }
}

/// Match the reference reader's JSON truth test, including numeric flags.
pub(super) fn flag(metadata: &Value, name: &str) -> bool {
    match metadata.get(name) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(value)) => value.as_f64() != Some(0.0),
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
    }
}

pub(crate) fn classify(directory: &Path, limits: &Limits) -> Result<Layout, Problem> {
    let (ignored, files): (Vec<_>, Vec<_>) = entries(directory, limits)?
        .into_iter()
        .partition(|name| name.starts_with('.'));
    let mut interpreted_files = Vec::new();
    if files.iter().any(|name| name == "ENCRYPTION") {
        let marker = fs::read(directory.join("ENCRYPTION")).unwrap_or_default();
        if String::from_utf8_lossy(&marker).trim() != "none" {
            return Err(Problem::new("encrypted_unsupported"));
        }
        interpreted_files.push(interpreted("ENCRYPTION", &marker));
    }
    if !files.iter().any(|name| name == "dump.json") {
        return Err(Problem::new("missing_dump_metadata"));
    }
    let bytes =
        fs::read(directory.join("dump.json")).map_err(|_| Problem::new("corrupt_dump_metadata"))?;
    let metadata: Value = super::input::parse(&bytes)
        .filter(Value::is_object)
        .ok_or_else(|| Problem::new("corrupt_dump_metadata"))?;
    interpreted_files.push(interpreted("dump.json", &bytes));
    let vpack_file = files.iter().any(|n| data_name(n, ".data.vpack").is_some());
    if flag(&metadata, "useVPack") || vpack_file {
        return Err(Problem::new("vpack_unsupported"));
    }
    let mut layout = Layout {
        metadata,
        ignored,
        files,
        interpreted: interpreted_files,
        ..Default::default()
    };
    for name in layout.files.iter().map(String::as_str) {
        if name == "dump.json" || name == "ENCRYPTION" {
            continue;
        } else if let Some(prefix) = name.strip_suffix(".structure.json").filter(|p| stem(p)) {
            layout
                .structures
                .insert(prefix.to_string(), name.to_string());
        } else if let Some((prefix, part)) = data_name(name, ".data.json") {
            layout
                .data
                .entry(prefix)
                .or_default()
                .push((part, name.to_string()));
        } else if let Some(view) = name.strip_suffix(".view.json").filter(|v| !v.is_empty()) {
            layout.views.push(view.to_string());
        } else {
            return Err(Problem::new("unknown_layout").file(name));
        }
    }
    for parts in layout.data.values_mut() {
        parts.sort();
    }
    if let Some(orphan) = layout
        .data
        .keys()
        .find(|s| !layout.structures.contains_key(*s))
    {
        return Err(
            Problem::new("unknown_layout").detail(format!("data without structure: {orphan}"))
        );
    }
    Ok(layout)
}
