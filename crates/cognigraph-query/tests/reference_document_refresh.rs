//! `DOCUMENT()` over the in-memory reference dataset reads the collections as
//! they are when the query runs: replacing or adding a collection after an
//! earlier lookup must not leave a stale id table behind.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn run(dataset: &InMemoryDataset, query: &str) -> Vec<Value> {
    parse_and_execute(query, dataset, &HashMap::new()).unwrap()
}

fn row(id: &str, n: i64) -> Value {
    let (_, key) = id.split_once('/').unwrap();
    json!({ "_id": id, "_key": key, "n": n })
}

/// Scans, direct reads and `DOCUMENT()` must report the same rows.
fn assert_agree(dataset: &InMemoryDataset, collection: &str, ids: &[&str]) {
    let scanned = run(
        dataset,
        &format!("FOR m IN {collection} SORT m._id RETURN [m._id, m.n, DOCUMENT(m._id).n]"),
    );
    for entry in &scanned {
        assert_eq!(
            entry[1], entry[2],
            "scan and DOCUMENT disagree: {scanned:?}"
        );
    }
    let mut seen: Vec<String> = scanned
        .iter()
        .map(|entry| entry[0].as_str().unwrap().to_string())
        .collect();
    seen.sort();
    let mut expected: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
    expected.sort();
    assert_eq!(seen, expected);
}

#[test]
fn insert_collection_after_a_warm_lookup_refreshes_document() {
    let mut dataset = InMemoryDataset::new().with_collection("c", vec![row("c/a", 7)]);
    assert_eq!(run(&dataset, r#"RETURN DOCUMENT("c/a").n"#), vec![json!(7)]);

    dataset.insert_collection("c", vec![row("c/a", 9)]);

    assert_eq!(
        run(&dataset, "FOR m IN c RETURN [m.n, DOCUMENT(m._id).n]"),
        vec![json!([9, 9])]
    );
    assert_agree(&dataset, "c", &["c/a"]);
}

#[test]
fn with_collection_after_a_warm_lookup_refreshes_document() {
    let dataset = InMemoryDataset::new().with_collection("c", vec![row("c/a", 7)]);
    assert_eq!(run(&dataset, r#"RETURN DOCUMENT("c/a").n"#), vec![json!(7)]);

    let dataset = dataset.with_collection("c", vec![row("c/a", 9)]);

    assert_eq!(
        run(&dataset, "FOR m IN c RETURN [m.n, DOCUMENT(m._id).n]"),
        vec![json!([9, 9])]
    );
    assert_agree(&dataset, "c", &["c/a"]);
}

#[test]
fn a_removed_row_is_no_longer_found_after_replacement() {
    let mut dataset =
        InMemoryDataset::new().with_collection("c", vec![row("c/a", 1), row("c/b", 2)]);
    assert_eq!(
        run(&dataset, r#"RETURN [DOCUMENT("c/a").n, DOCUMENT("c/b").n]"#),
        vec![json!([1, 2])]
    );

    dataset.insert_collection("c", vec![row("c/a", 3)]);

    assert_eq!(
        run(&dataset, r#"RETURN [DOCUMENT("c/a").n, DOCUMENT("c/b")]"#),
        vec![json!([3, null])]
    );
    assert_agree(&dataset, "c", &["c/a"]);

    let dataset = dataset.with_collection("c", Vec::new());
    assert_eq!(
        run(&dataset, r#"RETURN DOCUMENT("c/a")"#),
        vec![json!(null)]
    );
    assert_agree(&dataset, "c", &[]);
}

#[test]
fn a_collection_added_after_a_cached_miss_is_found() {
    let mut dataset = InMemoryDataset::new().with_collection("c", vec![row("c/a", 1)]);
    assert_eq!(
        run(&dataset, r#"RETURN DOCUMENT("d/x")"#),
        vec![json!(null)]
    );

    dataset.insert_collection("d", vec![row("d/x", 5)]);
    assert_eq!(run(&dataset, r#"RETURN DOCUMENT("d/x").n"#), vec![json!(5)]);
    assert_agree(&dataset, "d", &["d/x"]);

    let dataset = dataset.with_collection("e", vec![row("e/y", 6)]);
    assert_eq!(
        run(&dataset, r#"RETURN [DOCUMENT("d/x").n, DOCUMENT("e/y").n]"#),
        vec![json!([5, 6])]
    );
    assert_agree(&dataset, "e", &["e/y"]);
}

#[test]
fn a_clone_taken_before_replacement_keeps_its_own_rows() {
    let mut dataset = InMemoryDataset::new().with_collection("c", vec![row("c/a", 7)]);
    assert_eq!(run(&dataset, r#"RETURN DOCUMENT("c/a").n"#), vec![json!(7)]);
    let before = dataset.clone();

    dataset.insert_collection("c", vec![row("c/a", 9)]);

    assert_eq!(run(&before, r#"RETURN DOCUMENT("c/a").n"#), vec![json!(7)]);
    assert_eq!(run(&dataset, r#"RETURN DOCUMENT("c/a").n"#), vec![json!(9)]);
}
