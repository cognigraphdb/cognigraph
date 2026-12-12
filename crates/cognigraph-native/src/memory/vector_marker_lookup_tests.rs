//! A store written before the read marker was refused as an index field can
//! still hold a definition over `_vector`. The marker is derived on reads and
//! never stored, so no write or build can hold entries for it: such a
//! definition must never answer a lookup or hold a constraint. Equality
//! filters on the marker read the same rows as a scan, in every mode,
//! through every kind of write and a reopen.

use std::sync::atomic::Ordering;

use cognigraph_core::{
    CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
};
use serde_json::{Value, json};

use super::{NativeBackend, StorageMode, VectorMode};
use crate::storage::StoreOp;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("cognigraph-vector-marker-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MODES: [&str; 4] = [
    "memory",
    "resident-embedded",
    "resident-sidecar",
    "paged-sidecar",
];

fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    match mode {
        "memory" => NativeBackend::new(),
        "resident-embedded" => NativeBackend::open(path).unwrap(),
        "resident-sidecar" => {
            NativeBackend::open_with_modes(path, VectorMode::Sidecar, StorageMode::Resident, 0)
                .unwrap()
        }
        _ => NativeBackend::open_with_modes(path, VectorMode::Sidecar, StorageMode::Paged, 1024)
            .unwrap(),
    }
}

fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn marker_index(name: &str, unique: bool, sparse: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["_vector.dimension".into()],
        unique,
        sparse,
        name: Some(name.into()),
    }
}

/// Record `def` as an earlier version did, past today's refusal.
fn declare_as_before(backend: &NativeBackend, collection: &str, def: &IndexDef) {
    let mut state = backend.write_state().unwrap();
    let name = def.name.clone().unwrap();
    backend
        .persist(
            &mut state,
            &[StoreOp::PutIndex {
                collection,
                name: &name,
                def,
            }],
        )
        .unwrap();
    state
        .indexes
        .entry(collection.to_string())
        .or_default()
        .push(def.clone());
}

fn dimension_is(n: u64) -> Vec<FieldPredicate> {
    vec![FieldPredicate {
        path: vec!["_vector".into(), "dimension".into()],
        op: PredicateOp::Eq,
        value: json!(n),
    }]
}

fn keys(rows: Vec<Value>) -> Vec<String> {
    let mut keys: Vec<String> = rows
        .iter()
        .map(|row| row["_key"].as_str().unwrap().to_string())
        .collect();
    keys.sort();
    keys
}

/// The rows a filter returns, and the rows a full listing says match.
fn filtered_and_scanned(
    backend: &NativeBackend,
    collection: &str,
    predicates: &[FieldPredicate],
) -> (Vec<String>, Vec<String>) {
    let filtered =
        block(backend.list_documents_filtered(collection, predicates, None, None, None)).unwrap();
    let prepared = cognigraph_core::PredicateSet::new(predicates);
    let scanned = block(backend.list_documents(collection, None, None))
        .unwrap()
        .into_iter()
        .filter(|row| prepared.matches(row))
        .collect();
    (keys(filtered), keys(scanned))
}

fn assert_like_scan(backend: &NativeBackend, collection: &str, n: u64, want: &[&str], label: &str) {
    let (filtered, scanned) = filtered_and_scanned(backend, collection, &dimension_is(n));
    assert_eq!(scanned, want, "{label}: scan of {collection}");
    assert_eq!(filtered, want, "{label}: filter of {collection}");
}

/// Three collections, each with an earlier definition over the marker:
/// non-unique, unique sparse and unique not sparse.
const COLLECTIONS: [(&str, bool, bool); 3] = [
    ("plain", false, false),
    ("unique_sparse", true, true),
    ("unique_dense", true, false),
];

fn seed(backend: &NativeBackend) {
    for (collection, unique, sparse) in COLLECTIONS {
        block(backend.ensure_collection(collection, CollectionType::Document)).unwrap();
        block(backend.create_document(collection, json!({"_key": "a", "embedding": [1, 2]})))
            .unwrap();
        declare_as_before(backend, collection, &marker_index("dims", unique, sparse));
    }
}

#[test]
fn an_earlier_index_on_the_read_marker_never_hides_rows() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        seed(&backend);
        // Reopen the persistent modes so the store's own open path runs.
        let backend = if mode == "memory" {
            backend
        } else {
            drop(backend);
            open(&dir, mode)
        };
        for (collection, ..) in COLLECTIONS {
            let label = format!("{mode} {collection}");
            assert_like_scan(&backend, collection, 2, &["a"], &format!("{label} seeded"));
            // Inserts of the same and another dimension, and a row without
            // a vector: the marker is not a stored value, so nothing is
            // refused as a duplicate either.
            block(backend.create_document(collection, json!({"_key": "b", "embedding": [3, 4]})))
                .unwrap_or_else(|e| panic!("{label}: second row of dimension 2: {e}"));
            block(
                backend.create_document(collection, json!({"_key": "c", "embedding": [1, 2, 3]})),
            )
            .unwrap_or_else(|e| panic!("{label}: row of dimension 3: {e}"));
            block(backend.create_document(collection, json!({"_key": "d", "title": "none"})))
                .unwrap_or_else(|e| panic!("{label}: row without a vector: {e}"));
            assert_like_scan(
                &backend,
                collection,
                2,
                &["a", "b"],
                &format!("{label} inserted"),
            );
            assert_like_scan(
                &backend,
                collection,
                3,
                &["c"],
                &format!("{label} inserted"),
            );
            // An update that changes the dimension, a replace and a delete.
            block(backend.update_document(collection, "c", json!({"embedding": [5, 6]}))).unwrap();
            block(backend.replace_document(collection, "d", json!({"embedding": [7, 8, 9]})))
                .unwrap();
            block(backend.delete_document(collection, "a")).unwrap();
            assert_like_scan(
                &backend,
                collection,
                2,
                &["b", "c"],
                &format!("{label} changed"),
            );
            assert_like_scan(&backend, collection, 3, &["d"], &format!("{label} changed"));
        }
        if mode != "memory" {
            drop(backend);
            let backend = open(&dir, mode);
            // Rows without a marker value do not share one.
            assert!(
                backend.verify_vector_constraints().unwrap().is_empty(),
                "{mode}"
            );
            for (collection, ..) in COLLECTIONS {
                let label = format!("{mode} {collection} reopened");
                assert_like_scan(&backend, collection, 2, &["b", "c"], &label);
                assert_like_scan(&backend, collection, 3, &["d"], &label);
            }
        }
    }
}

#[test]
fn an_earlier_index_on_the_read_marker_is_not_offered_for_equality() {
    let dir = TempDir::new();
    let backend = open(&dir, "memory");
    seed(&backend);
    for (collection, ..) in COLLECTIONS {
        let path = vec!["_vector".to_string(), "dimension".to_string()];
        assert_eq!(
            block(backend.equality_index(collection, &path, Some(&json!(2)))).unwrap(),
            None,
            "{collection}"
        );
        assert!(!block(backend.index_answers_equality(collection, "dims")).unwrap());
        let before = backend.filtered_scans.load(Ordering::SeqCst);
        block(backend.list_documents_filtered(collection, &dimension_is(2), None, None, None))
            .unwrap();
        assert_ne!(
            backend.filtered_scans.load(Ordering::SeqCst),
            before,
            "{collection}: the filter must scan"
        );
    }
    // It is still listed, so it can be dropped.
    let listed = block(backend.list_indexes("plain")).unwrap();
    assert!(listed.iter().any(|def| def.name.as_deref() == Some("dims")));
    assert!(block(backend.drop_index("plain", "dims")).unwrap());
}
