//! Edge resolution at scale: one streaming pass over each edge collection,
//! key lookups instead of document reads, a capped list of unresolved edges
//! with a total, and no report for edges into a collection whose name was
//! refused.

use super::load::{Loader, UNRESOLVED_EDGE_REPORT_LIMIT};
use super::*;
use cognigraph_core::{CollectionType, GraphBackend};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

const BATCH: usize = 10_000;

/// A paged staging store with `targets` documents in `people` and one edge
/// per entry of `edges` (`(key, from key, to key)`) in `knows`.
fn staged(
    root: &Path,
    targets: usize,
    edges: impl Iterator<Item = (String, String, String)>,
) -> Loader {
    let loader = Loader::open(&root.join("store.redb")).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(
            loader
                .backend
                .ensure_collection("people", CollectionType::Document),
        )
        .unwrap();
    runtime
        .block_on(
            loader
                .backend
                .ensure_collection("knows", CollectionType::Edge),
        )
        .unwrap();
    let people: Vec<Value> = (0..targets)
        .map(|i| json!({"_key": format!("p{i:07}")}))
        .collect();
    for chunk in people.chunks(BATCH) {
        loader
            .backend
            .bulk_insert("people", chunk.to_vec())
            .unwrap();
    }
    let mut batch = Vec::with_capacity(BATCH);
    for (key, from, to) in edges {
        batch.push(
            json!({"_key": key, "_from": format!("people/{from}"), "_to": format!("people/{to}")}),
        );
        if batch.len() == BATCH {
            loader
                .backend
                .bulk_insert("knows", std::mem::take(&mut batch))
                .unwrap();
        }
    }
    if !batch.is_empty() {
        loader.backend.bulk_insert("knows", batch).unwrap();
    }
    loader
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|name| (*name).to_string()).collect()
}

#[test]
fn two_hundred_thousand_edges_resolve_in_one_pass_within_the_time_bound() {
    const EDGES: usize = 200_000;
    let temp = tempfile::tempdir().unwrap();
    let loader = staged(
        temp.path(),
        EDGES,
        (0..EDGES).map(|i| {
            (
                format!("e{i:07}"),
                format!("p{i:07}"),
                format!("p{:07}", (i + 1) % EDGES),
            )
        }),
    );
    let started = Instant::now();
    let problems = loader
        .resolve(
            &["knows".to_string()],
            &names(&["people", "knows"]),
            &BTreeSet::new(),
        )
        .unwrap();
    let elapsed = started.elapsed();
    assert!(problems.is_empty(), "{problems:?}");
    assert!(
        elapsed < Duration::from_secs(8),
        "resolving {EDGES} edges took {elapsed:?}"
    );
}

#[test]
fn mass_unresolved_edges_are_reported_up_to_the_limit_with_a_total() {
    const EDGES: usize = 250;
    let temp = tempfile::tempdir().unwrap();
    // Every edge points at a missing document; keys sort in report order.
    let loader = staged(
        temp.path(),
        1,
        (0..EDGES).map(|i| {
            (
                format!("e{i:04}"),
                "p0000000".to_string(),
                format!("gone{i}"),
            )
        }),
    );
    let problems = loader
        .resolve(
            &["knows".to_string()],
            &names(&["people", "knows"]),
            &BTreeSet::new(),
        )
        .unwrap();
    let listed: Vec<_> = problems
        .iter()
        .filter(|problem| problem.code == "unresolved_edge")
        .map(|problem| problem.key.as_deref().unwrap().to_string())
        .collect();
    let expected: Vec<_> = (0..UNRESOLVED_EDGE_REPORT_LIMIT)
        .map(|i| format!("e{i:04}"))
        .collect();
    assert_eq!(listed, expected);
    assert_eq!(UNRESOLVED_EDGE_REPORT_LIMIT, 100);
    let summary = problems.last().unwrap();
    assert_eq!(
        serde_json::to_value(summary).unwrap(),
        json!({"code": "unresolved_edges_truncated", "collection": "knows", "count": EDGES})
    );
    assert_eq!(problems.len(), UNRESOLVED_EDGE_REPORT_LIMIT + 1);
}

#[test]
fn up_to_the_limit_no_total_is_added() {
    let temp = tempfile::tempdir().unwrap();
    let loader = staged(
        temp.path(),
        1,
        (0..UNRESOLVED_EDGE_REPORT_LIMIT).map(|i| {
            (
                format!("e{i:04}"),
                "p0000000".to_string(),
                format!("gone{i}"),
            )
        }),
    );
    let problems = loader
        .resolve(
            &["knows".to_string()],
            &names(&["people", "knows"]),
            &BTreeSet::new(),
        )
        .unwrap();
    assert_eq!(problems.len(), UNRESOLVED_EDGE_REPORT_LIMIT);
    assert!(
        problems
            .iter()
            .all(|problem| problem.code == "unresolved_edge")
    );
}

/// A plain dump with a document collection `name` holding `x1` and an edge
/// collection `links` whose only edge points into it.
fn dump_with_edges_into(root: &Path, name: &str) -> std::path::PathBuf {
    let dump = root.join("dump");
    std::fs::create_dir(&dump).unwrap();
    std::fs::write(
        dump.join("dump.json"),
        r#"{"database":"names","useEnvelope":false,"useVPack":false}"#,
    )
    .unwrap();
    std::fs::write(dump.join("ENCRYPTION"), "none").unwrap();
    for (stem, collection, kind) in [
        ("target_00000000000000000000000000000000", name, 2),
        ("links_11111111111111111111111111111111", "links", 3),
    ] {
        std::fs::write(
            dump.join(format!("{stem}.structure.json")),
            json!({"parameters": {"name": collection, "type": kind, "isSystem": false}, "indexes": []})
                .to_string(),
        )
        .unwrap();
    }
    let mut target =
        std::fs::File::create(dump.join("target_00000000000000000000000000000000.data.json"))
            .unwrap();
    writeln!(target, "{}", json!({"_key": "x1"})).unwrap();
    let mut links =
        std::fs::File::create(dump.join("links_11111111111111111111111111111111.data.json"))
            .unwrap();
    writeln!(
        links,
        "{}",
        json!({"_key": "l1", "_from": format!("{name}/x1"), "_to": format!("{name}/x1")})
    )
    .unwrap();
    dump
}

#[test]
fn edges_into_a_collection_whose_name_is_refused_are_not_reported_again() {
    for (name, code) in [
        ("order-lines", "incompatible_collection_name"),
        ("facts", "reserved_collection_name"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let run = Options {
            dump: dump_with_edges_into(temp.path(), name),
            output: temp.path().join("store.redb"),
            dry_run: true,
            report: None,
            limits: Default::default(),
        };
        let outcome = import(&run, Stage::Never);
        assert_eq!(outcome.code, EXIT_REJECTED);
        let errors: Vec<_> = outcome
            .report
            .unwrap()
            .errors
            .iter()
            .map(|problem| {
                (
                    problem.code,
                    problem.collection.as_deref().map(str::to_string),
                )
            })
            .collect();
        assert_eq!(errors, vec![(code, Some(name.to_string()))], "{name}");
    }
}
