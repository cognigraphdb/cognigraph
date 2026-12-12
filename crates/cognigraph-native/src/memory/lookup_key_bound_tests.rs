//! A lookup through a non-unique index reads the entry of every stored
//! spelling of each number it compares (`0`, `0.0` and `-0.0` for zero), so
//! the keys it reads multiply with every numeric field. Choosing an index
//! lists no keys, and a lookup that would read more than
//! `MAX_LOOKUP_KEYS` keys uses a narrower index or scans, with the same rows
//! as a scan in every storage mode.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cognigraph_core::{
    CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::lookup_keys::{MAX_LOOKUP_KEYS, generated_value_keys};
use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-key-bound-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    match mode {
        "memory" => NativeBackend::new(),
        "resident" => NativeBackend::open(dir.0.join("resident.redb")).unwrap(),
        _ => NativeBackend::open_with_modes(
            dir.0.join("paged.redb"),
            VectorMode::Sidecar,
            StorageMode::Paged,
            1 << 20,
        )
        .unwrap(),
    }
}

fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn field(i: usize) -> String {
    format!("f{i}")
}

fn index(name: &str, fields: &[String]) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: fields.to_vec(),
        unique: false,
        sparse: false,
        name: Some(name.into()),
    }
}

fn eq(path: &str, value: Value) -> FieldPredicate {
    FieldPredicate {
        path: vec![path.to_string()],
        op: PredicateOp::Eq,
        value,
    }
}

fn zeros(fields: impl IntoIterator<Item = usize>) -> Vec<FieldPredicate> {
    fields
        .into_iter()
        .map(|i| eq(&field(i), json!(0)))
        .collect()
}

/// Rows whose eight number fields are zero or one, each written as an
/// integer, a float or (for zero) a negative float, so a lookup finds them
/// only by reading every spelling.
fn seed(backend: &NativeBackend) {
    block(backend.ensure_collection("rows", CollectionType::Document)).unwrap();
    let all: Vec<String> = (0..8).map(field).collect();
    let mut wider = all.clone();
    wider.push("missing".into());
    for def in [
        index("all_eight", &all),
        index("all_eight_and_missing", &wider),
        index("last_six", &all[2..]),
        index("first_two", &all[..2]),
        index("first_twice", &[field(0), field(0)]),
        index("first_six_times", &vec![field(0); 6]),
        index("tag", &["tag".into()]),
    ] {
        block(backend.ensure_index("rows", &def)).unwrap();
    }
    for row in 0..30usize {
        let mut doc = json!({"_key": format!("r{row:02}"), "tag": format!("t{}", row % 3)});
        for i in 0..8 {
            let spelling = (row + i) % 3;
            doc[field(i)] = if row % 4 == 0 {
                [json!(0), json!(0.0), json!(-0.0)][spelling].clone()
            } else {
                [json!(1), json!(1.0), json!(1)][spelling].clone()
            };
        }
        block(backend.create_document("rows", doc)).unwrap();
    }
}

fn keys(rows: Vec<Value>) -> Vec<String> {
    let mut keys: Vec<String> = rows
        .iter()
        .map(|row| row["_key"].as_str().unwrap().to_string())
        .collect();
    keys.sort();
    keys
}

/// The rows a filter returns, whether it scanned, the value keys it
/// generated, and the rows a full listing says match.
fn probe(
    backend: &NativeBackend,
    predicates: &[FieldPredicate],
) -> (Vec<String>, bool, usize, Vec<String>) {
    let scans = backend.filtered_scans.load(Ordering::SeqCst);
    let generated = generated_value_keys();
    let rows =
        block(backend.list_documents_filtered("rows", predicates, None, None, None)).unwrap();
    let generated = generated_value_keys() - generated;
    let scanned = backend.filtered_scans.load(Ordering::SeqCst) != scans;
    let prepared = cognigraph_core::PredicateSet::new(predicates);
    let expected = block(backend.list_documents("rows", None, None))
        .unwrap()
        .into_iter()
        .filter(|row| prepared.matches(row))
        .collect();
    (keys(rows), scanned, generated, keys(expected))
}

struct Case {
    label: &'static str,
    predicates: Vec<FieldPredicate>,
    /// Whether an index within the bound can answer.
    indexed: bool,
    /// Value keys the lookup reads, at most.
    keys: usize,
}

fn cases() -> Vec<Case> {
    vec![
        // Every field of `all_eight`: 3^8 = 6,561 keys, over the bound;
        // `first_two` (9 keys) answers instead.
        Case {
            label: "eight zero fields",
            predicates: zeros(0..8),
            indexed: true,
            keys: 9,
        },
        // `all_eight_and_missing` lacks its last predicate and
        // `all_eight` one field; `first_two` answers.
        Case {
            label: "seven zero fields",
            predicates: zeros(0..7),
            indexed: true,
            keys: 9,
        },
        // Only `last_six` covers: 3^6 = 729 keys, over the bound: scan.
        Case {
            label: "the last six fields",
            predicates: zeros(2..8),
            indexed: false,
            keys: 0,
        },
        // A field named twice by an index: 3 x 3 keys. `first_six_times`
        // names it six times: 729 keys, over the bound.
        Case {
            label: "a field indexed twice",
            predicates: zeros(0..1),
            indexed: true,
            keys: 9,
        },
        Case {
            label: "a string",
            predicates: vec![eq("tag", json!("t1"))],
            indexed: true,
            keys: 1,
        },
        Case {
            label: "ones and a string",
            predicates: vec![
                eq("f0", json!(1)),
                eq("f1", json!(1.0)),
                eq("tag", json!("t2")),
            ],
            indexed: true,
            keys: 4,
        },
    ]
}

#[test]
fn wide_numeric_lookups_read_a_bounded_number_of_keys_and_the_rows_a_scan_finds() {
    let dir = TempDir::new();
    let mut failures = Vec::new();
    for mode in ["memory", "resident", "paged"] {
        let backend = open(&dir, mode);
        seed(&backend);
        for case in cases() {
            // Twice: the first lookup builds the index entries.
            for pass in ["first", "second"] {
                let (rows, scanned, generated, expected) = probe(&backend, &case.predicates);
                let label = format!("{mode} {} ({pass})", case.label);
                if rows != expected {
                    failures.push(format!("{label}: rows {rows:?}, scan {expected:?}"));
                }
                if expected.is_empty() {
                    failures.push(format!("{label}: the probe matches no row"));
                }
                if scanned == case.indexed {
                    failures.push(format!("{label}: scanned {scanned}"));
                }
                if generated > case.keys || generated > MAX_LOOKUP_KEYS {
                    failures.push(format!(
                        "{label}: {generated} value keys generated, at most {} expected",
                        case.keys
                    ));
                }
            }
        }
        // An index past the bound for every probe is never built.
        let state = backend.read_state().unwrap();
        let mut built: Vec<&String> = state
            .lookups
            .get("rows")
            .map(|l| l.keys().collect())
            .unwrap_or_default();
        built.sort();
        if built != ["first_twice", "first_two", "tag"] {
            failures.push(format!("{mode}: built {built:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
