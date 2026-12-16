//! Equality filters that cover every field of a non-unique index read the
//! documents the index names, in every storage mode, and stay exact through
//! every kind of write, an index drop and a reopen.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cognigraph_core::{
    BatchOp, CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-secondary-{}", Uuid::new_v4()));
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
        "paged" => NativeBackend::open_with_modes(
            dir.0.join("paged.redb"),
            VectorMode::Sidecar,
            StorageMode::Paged,
            1 << 20,
        )
        .unwrap(),
        other => panic!("unknown mode {other}"),
    }
}

const MODES: [&str; 3] = ["memory", "resident", "paged"];

fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn eq(path: &str, value: Value) -> FieldPredicate {
    FieldPredicate {
        path: path.split('.').map(str::to_string).collect(),
        op: PredicateOp::Eq,
        value,
    }
}

fn index(fields: &[&str], name: &str) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: fields.iter().map(|f| f.to_string()).collect(),
        unique: false,
        sparse: false,
        name: Some(name.into()),
    }
}

fn seed(backend: &NativeBackend) {
    block(backend.ensure_collection("rows", CollectionType::Edge)).unwrap();
    block(backend.ensure_index("rows", &index(&["space", "chunk"], "space_chunk"))).unwrap();
    block(backend.ensure_index("rows", &index(&["chunk"], "chunk"))).unwrap();
    for i in 0..60 {
        block(backend.create_edge(
            "rows",
            json!({"_key": format!("r{i:02}"), "_from": "v/a", "_to": "v/b",
                   "space": format!("s{}", i % 3), "chunk": format!("c{}", i % 4),
                   "n": i}),
        ))
        .unwrap();
    }
}

/// Sorted keys of the rows matching `predicates`, and whether the call scanned.
fn lookup(backend: &NativeBackend, predicates: &[FieldPredicate]) -> (Vec<String>, bool) {
    let before = backend.filtered_scans.load(Ordering::SeqCst);
    let rows =
        block(backend.list_documents_filtered("rows", predicates, None, None, None)).unwrap();
    let scanned = backend.filtered_scans.load(Ordering::SeqCst) != before;
    let mut keys: Vec<String> = rows
        .iter()
        .map(|row| row["_key"].as_str().unwrap().to_string())
        .collect();
    keys.sort();
    (keys, scanned)
}

/// The same answer computed from a full listing.
fn expected(backend: &NativeBackend, predicates: &[FieldPredicate]) -> Vec<String> {
    let prepared = cognigraph_core::PredicateSet::new(predicates);
    let mut keys: Vec<String> = block(backend.list_documents("rows", None, None))
        .unwrap()
        .into_iter()
        .filter(|row| prepared.matches(row))
        .map(|row| row["_key"].as_str().unwrap().to_string())
        .collect();
    keys.sort();
    keys
}

fn assert_indexed(backend: &NativeBackend, predicates: &[FieldPredicate], label: &str) {
    let (keys, scanned) = lookup(backend, predicates);
    assert!(!scanned, "{label}: scanned");
    assert_eq!(keys, expected(backend, predicates), "{label}");
}

fn probes() -> Vec<Vec<FieldPredicate>> {
    vec![
        vec![eq("space", json!("s1")), eq("chunk", json!("c2"))],
        vec![eq("chunk", json!("c3")), eq("space", json!("s0"))],
        vec![eq("chunk", json!("c1"))],
        vec![eq("space", json!("s2")), eq("chunk", json!("nope"))],
        vec![
            eq("space", json!("s1")),
            eq("chunk", json!("c1")),
            eq("n", json!(13)),
        ],
    ]
}

#[test]
fn equalities_on_every_field_of_a_non_unique_index_read_without_scanning() {
    let dir = TempDir::new();
    for mode in MODES {
        let backend = open(&dir, mode);
        seed(&backend);
        for predicates in probes() {
            assert_indexed(&backend, &predicates, &format!("{mode}: {predicates:?}"));
        }
        // A field of the compound index alone is not enough for it.
        let (_, scanned) = lookup(&backend, &[eq("space", json!("s1"))]);
        assert!(scanned, "{mode}: partial compound must scan");
    }
}

#[test]
fn every_write_keeps_the_lookup_exact() {
    let dir = TempDir::new();
    for mode in MODES {
        let backend = open(&dir, mode);
        seed(&backend);
        // Build the lookup first, then change rows under it.
        assert_indexed(&backend, &probes()[0], mode);
        block(backend.create_edge(
            "rows",
            json!({"_key": "new", "_from": "v/a", "_to": "v/b", "space": "s1", "chunk": "c2"}),
        ))
        .unwrap();
        block(backend.update_document("rows", "r05", json!({"chunk": "c2", "space": "s1"})))
            .unwrap();
        block(backend.replace_document(
            "rows",
            "r09",
            json!({"_from": "v/a", "_to": "v/b", "space": "s9", "chunk": "c2"}),
        ))
        .unwrap();
        block(backend.delete_document("rows", "r21")).unwrap();
        block(backend.execute_batch(vec![
            BatchOp::Delete {
                collection: "rows".into(),
                key: "r33".into(),
            },
            BatchOp::Insert {
                collection: "rows".into(),
                doc: json!({"_key": "batched", "_from": "v/a", "_to": "v/b",
                            "space": "s1", "chunk": "c2"}),
            },
            BatchOp::Replace {
                collection: "rows".into(),
                key: "r45".into(),
                doc: json!({"_from": "v/a", "_to": "v/b", "space": "s0", "chunk": "c9"}),
            },
        ]))
        .unwrap();
        for (space, chunk) in [("s1", "c2"), ("s0", "c7")] {
            block(backend.upsert_edge(
                "rows",
                "v/x",
                "v/y",
                "R",
                json!({"space": space, "chunk": chunk}),
            ))
            .unwrap();
        }
        // A batch that fails leaves no trace in the lookup.
        let failed = block(backend.execute_batch(vec![
            BatchOp::Insert {
                collection: "rows".into(),
                doc: json!({"_key": "ghost", "_from": "v/a", "_to": "v/b",
                            "space": "s1", "chunk": "c2"}),
            },
            BatchOp::Insert {
                collection: "rows".into(),
                doc: json!({"_key": "r00", "_from": "v/a", "_to": "v/b"}),
            },
        ]));
        assert!(failed.is_err(), "{mode}: the batch must fail");
        for predicates in probes()
            .into_iter()
            .chain([vec![eq("space", json!("s9")), eq("chunk", json!("c2"))]])
            .chain([vec![eq("chunk", json!("c9"))]])
        {
            assert_indexed(&backend, &predicates, &format!("{mode}: {predicates:?}"));
        }
        let (keys, _) = lookup(
            &backend,
            &[eq("space", json!("s1")), eq("chunk", json!("c2"))],
        );
        assert!(keys.contains(&"new".to_string()), "{mode}");
        assert!(keys.contains(&"batched".to_string()), "{mode}");
        assert!(keys.contains(&"r05".to_string()), "{mode}");
        assert!(!keys.contains(&"ghost".to_string()), "{mode}");
        assert_one_entry_per_row(&backend, mode);
    }
}

/// Every row has exactly one entry in each built non-sparse index: a write
/// that leaves a stale entry behind shows here even though the re-checked
/// predicates keep it out of results.
fn assert_one_entry_per_row(backend: &NativeBackend, mode: &str) {
    let rows = block(backend.list_documents("rows", None, None))
        .unwrap()
        .len();
    let state = backend.read_state().unwrap();
    for (name, entries) in state.lookups.get("rows").expect("built") {
        let held: usize = entries.values().map(|holders| holders.len()).sum();
        assert_eq!(held, rows, "{mode}: index {name} holds {held} entries");
        assert!(
            entries.values().all(|holders| !holders.is_empty()),
            "{mode}: index {name} keeps an empty value"
        );
    }
}

#[test]
fn a_dropped_index_scans_and_a_redeclared_one_reads_again() {
    let dir = TempDir::new();
    for mode in MODES {
        let backend = open(&dir, mode);
        seed(&backend);
        let probe = &probes()[0];
        assert_indexed(&backend, probe, mode);
        for name in ["space_chunk", "chunk"] {
            assert!(block(backend.drop_index("rows", name)).unwrap(), "{name}");
        }
        let (keys, scanned) = lookup(&backend, probe);
        assert!(scanned, "{mode}: dropped index must scan");
        assert_eq!(keys, expected(&backend, probe), "{mode}");
        // Rows written while no index existed are found once it is back.
        block(backend.create_edge(
            "rows",
            json!({"_key": "between", "_from": "v/a", "_to": "v/b", "space": "s1", "chunk": "c2"}),
        ))
        .unwrap();
        block(backend.ensure_index("rows", &index(&["space", "chunk"], "space_chunk"))).unwrap();
        assert_indexed(&backend, probe, mode);
        assert!(lookup(&backend, probe).0.contains(&"between".to_string()));
    }
}

#[test]
fn a_reopened_store_answers_from_the_declared_index() {
    for mode in ["resident", "paged"] {
        let dir = TempDir::new();
        {
            let backend = open(&dir, mode);
            seed(&backend);
            assert_indexed(&backend, &probes()[0], mode);
        }
        let backend = open(&dir, mode);
        block(backend.create_edge(
            "rows",
            json!({"_key": "after", "_from": "v/a", "_to": "v/b", "space": "s1", "chunk": "c2"}),
        ))
        .unwrap();
        for predicates in probes() {
            assert_indexed(&backend, &predicates, &format!("{mode} reopened"));
        }
        assert!(
            lookup(&backend, &probes()[0])
                .0
                .contains(&"after".to_string())
        );
    }
}

#[test]
fn numbers_match_whichever_spelling_they_were_stored_with() {
    let dir = TempDir::new();
    for mode in MODES {
        let backend = open(&dir, mode);
        block(backend.ensure_collection("nums", CollectionType::Document)).unwrap();
        block(backend.ensure_index("nums", &index(&["k"], "k"))).unwrap();
        for (key, value) in [
            ("int", json!(7)),
            ("float", json!(7.0)),
            ("other", json!(8)),
        ] {
            block(backend.create_document("nums", json!({"_key": key, "k": value}))).unwrap();
        }
        let before = backend.filtered_scans.load(Ordering::SeqCst);
        let rows =
            block(backend.list_documents_filtered("nums", &[eq("k", json!(7))], None, None, None))
                .unwrap();
        assert_eq!(
            backend.filtered_scans.load(Ordering::SeqCst),
            before,
            "{mode}"
        );
        let mut keys: Vec<&str> = rows.iter().map(|r| r["_key"].as_str().unwrap()).collect();
        keys.sort();
        assert_eq!(keys, ["float", "int"], "{mode}");
    }
}

#[test]
fn indexed_filters_only_copy_selected_output() {
    use super::documents::OWNED_READS;
    let dir = TempDir::new();
    let backend = open(&dir, "paged");
    block(backend.ensure_collection("rows", CollectionType::Document)).unwrap();
    block(backend.ensure_index("rows", &index(&["group"], "group"))).unwrap();
    for key in ["a", "b", "c"] {
        backend
            .create_document_impl(
                "rows",
                json!({"_key":key,"group":1,"blob":"x".repeat(100_000)}),
            )
            .unwrap();
        backend.fetch_paged("rows", key).unwrap().unwrap();
    }
    let filter = |p: &[FieldPredicate], fields: Option<&[String]>, offset| {
        backend
            .list_documents_filtered_impl("rows", p, fields, None, Some(offset))
            .unwrap()
    };
    let group = eq("group", json!(1));
    OWNED_READS.set(0);
    assert!(filter(&[group.clone(), eq("absent", json!(1))], None, 0).is_empty());
    assert_eq!(OWNED_READS.get(), 0);
    let p = &[group];
    assert!(filter(p, None, 3).is_empty());
    assert_eq!(OWNED_READS.get(), 0);
    let narrow = filter(p, Some(&["_key".into()]), 2);
    assert_eq!(narrow.len(), 1);
    assert!(narrow[0].get("blob").is_none());
    assert_eq!(OWNED_READS.get(), 0);
    let mut full = filter(p, None, 2);
    full[0]["blob"] = json!("changed");
    assert_eq!(
        backend
            .fetch_paged("rows", full[0]["_key"].as_str().unwrap())
            .unwrap()
            .unwrap()["blob"]
            .as_str()
            .unwrap()
            .len(),
        100_000
    );
}
