//! A dump whose collections have names only a quoted CGQL name can spell is
//! imported unchanged: documents, edges between them and a carried
//! constraint. A name the store or CGQL cannot use, or one the server owns,
//! is still refused.

use super::*;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::json;
use std::path::{Path, PathBuf};

/// Punctuation, spaces, a leading digit, other scripts, reserved words in
/// either case, a backtick, and names one character away from a refused one.
const NAMES: [&str; 14] = [
    "order-lines",
    "filter",
    "COUNT",
    "9lives",
    "a b",
    "a.b:c",
    "naïve ☕",
    "back`tick",
    "say \"hi\"",
    "$",
    "$s",
    "$edge",
    "$PATH_x",
    "a$sq0",
];

/// Writes the dump as arangodump does: a name that is not a plain identifier
/// has a numeric id in its file names and only the structure spells it.
fn dump(root: &Path, collections: &[(&str, u8, Vec<serde_json::Value>)]) -> PathBuf {
    let dump = root.join("dump");
    std::fs::create_dir(&dump).unwrap();
    std::fs::write(
        dump.join("dump.json"),
        r#"{"database":"names","useEnvelope":false,"useVPack":false}"#,
    )
    .unwrap();
    std::fs::write(dump.join("ENCRYPTION"), "none").unwrap();
    for (i, (name, kind, documents)) in collections.iter().enumerate() {
        let stem = format!("{}_{i:032x}", 100 + i);
        let indexes = if *kind == 2 {
            json!([{"type": "persistent", "name": "by n", "fields": ["n"], "unique": true}])
        } else {
            json!([])
        };
        std::fs::write(
            dump.join(format!("{stem}.structure.json")),
            json!({"parameters": {"name": name, "type": kind}, "indexes": indexes}).to_string(),
        )
        .unwrap();
        let lines: String = documents.iter().map(|d| format!("{d}\n")).collect();
        std::fs::write(dump.join(format!("{stem}.data.json")), lines).unwrap();
    }
    dump
}

fn run(dump: PathBuf, output: PathBuf) -> Outcome {
    let options = Options {
        dump,
        output,
        dry_run: false,
        report: None,
        limits: Default::default(),
    };
    import(&options, Stage::Never)
}

#[test]
fn collections_only_a_quoted_name_can_spell_are_imported_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let mut collections: Vec<_> = NAMES
        .iter()
        .map(|name| {
            let id = format!("{name}/k1");
            (*name, 2, vec![json!({"_key": "k1", "_id": id, "n": 1})])
        })
        .collect();
    let edges = NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let next = NAMES[(i + 1) % NAMES.len()];
            json!({"_key": format!("e{i}"), "_from": format!("{name}/k1"), "_to": format!("{next}/k1")})
        })
        .collect();
    collections.push(("links-to", 3, edges));
    let store = temp.path().join("store.redb");
    let outcome = run(dump(temp.path(), &collections), store.clone());
    let report = outcome.report.unwrap();
    assert_eq!(outcome.code, EXIT_OK, "{:?}", report.errors);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let backend = NativeBackend::open(&store).unwrap();
        for name in NAMES {
            let documents = backend.list_documents(name, None, None).await.unwrap();
            let id = format!("{name}/k1");
            assert_eq!(documents, [json!({"_key": "k1", "_id": id, "n": 1})]);
            let indexes = backend.list_indexes(name).await.unwrap();
            assert!(
                indexes.iter().any(|i| i.unique && i.fields == ["n"]),
                "{name}"
            );
        }
        let edges = backend
            .list_documents("links-to", None, None)
            .await
            .unwrap();
        assert_eq!(edges.len(), NAMES.len());
        let listed = backend.list_collections().await.unwrap();
        let kind = |name: &str| {
            listed
                .iter()
                .find(|c| c.name == name)
                .map(|c| c.collection_type.as_str())
        };
        assert_eq!(kind("links-to"), Some("edge"));
        assert_eq!(kind("filter"), Some("document"));
    });
}

#[test]
fn a_name_the_store_or_cgql_cannot_use_is_refused_and_publishes_nothing() {
    for (name, code) in [
        ("", "incompatible_collection_name"),
        ("a/b", "incompatible_collection_name"),
        ("a\0b", "incompatible_collection_name"),
        ("$sq", "incompatible_collection_name"),
        ("$edge_x", "incompatible_collection_name"),
        ("$path_", "incompatible_collection_name"),
        ("facts", "reserved_collection_name"),
        ("side_views", "reserved_collection_name"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path().join("store.redb");
        let documents = vec![json!({"_key": "k1", "n": 1})];
        let outcome = run(dump(temp.path(), &[(name, 2, documents)]), store.clone());
        assert_eq!(outcome.code, EXIT_REJECTED, "{name:?}");
        let errors = outcome.report.unwrap().errors;
        assert_eq!(errors.len(), 1, "{name:?}");
        assert_eq!(errors[0].code, code, "{name:?}");
        assert_eq!(errors[0].collection.as_deref(), Some(name));
        assert!(!store.exists(), "{name:?}");
    }
}
