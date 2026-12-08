//! A canonical pass over a large record holds one JSON tree of it at a time:
//! the tree is normalised in place and the canonical bytes are hashed or
//! compared as they are written, not collected first.

use serde::Serialize;
use serde_json::Value;

use super::*;
use crate::alloc_probe::thread_peak;

#[derive(Serialize)]
struct Row {
    source: String,
    relation: String,
    target: String,
    evidence_chunk_id: String,
}

#[derive(Serialize)]
struct Record {
    _key: String,
    record_digest: String,
    rows: Vec<Row>,
}

fn rows() -> Vec<Row> {
    (0..20_000)
        .map(|index| Row {
            source: format!("supplier-{index}"),
            relation: "SUPPLIES".into(),
            target: format!("customer-{index}"),
            evidence_chunk_id: format!("chunk-{index:06}"),
        })
        .collect()
}

/// The heap one JSON tree of `value` takes.
fn one_tree<T: Serialize>(value: &T) -> usize {
    let (tree, bytes) = thread_peak(|| serde_json::to_value(value).unwrap());
    drop(tree);
    bytes
}

/// Half the canonical byte length covers the digest and the map nodes of
/// the tree being built; a second tree, or a buffer of the canonical bytes,
/// does not fit in it.
fn assert_one_tree<T: Serialize>(label: &str, peak: usize, tree: usize, value: &T) {
    let bytes = canonical_json_bytes(value).unwrap().len();
    assert!(
        peak < tree + bytes / 2,
        "{label} held {peak} bytes at once; one JSON tree is {tree} bytes, the canonical bytes {bytes}"
    );
}

#[test]
fn a_canonical_digest_holds_one_json_tree() {
    let rows = rows();
    let tree = one_tree(&rows);
    let (_, peak) = thread_peak(|| canonical_digest(&rows).unwrap());
    assert_one_tree("canonical_digest", peak, tree, &rows);
}

#[test]
fn a_record_digest_holds_one_json_tree() {
    let record = Record {
        _key: "record".into(),
        record_digest: String::new(),
        rows: rows(),
    };
    let tree = one_tree(&record);
    let (_, peak) = thread_peak(|| record_digest(&record, "record_digest").unwrap());
    assert_one_tree("record_digest", peak, tree, &record);
}

#[test]
fn a_governance_canonical_digest_holds_one_json_tree() {
    let rows = rows();
    let tree = one_tree(&rows);
    let (_, peak) = thread_peak(|| cognigraph_governance::canonical_digest(&rows).unwrap());
    assert_one_tree("governance canonical_digest", peak, tree, &rows);
}

#[test]
fn a_streamed_digest_is_the_digest_of_the_canonical_bytes() {
    // Keys and text not in NFC, and keys out of order, exercise the
    // normalisation the bytes go through.
    let value = serde_json::json!({
        "zeta": ["Cafe\u{301}", 7, null, true],
        "e\u{301}clair": {"b": "\u{212b}ngstr\u{f6}m", "a": -3},
    });
    let bytes = canonical_json_bytes(&value).unwrap();
    assert_eq!(
        String::from_utf8(bytes.clone()).unwrap(),
        "{\"zeta\":[\"Caf\u{e9}\",7,null,true],\"\u{e9}clair\":{\"a\":-3,\"b\":\"\u{c5}ngstr\u{f6}m\"}}"
    );
    assert_eq!(canonical_digest(&value).unwrap(), digest_bytes(&bytes));
    let governance = cognigraph_governance::canonical_json_bytes(&value).unwrap();
    assert_eq!(governance, bytes);
    assert_eq!(
        cognigraph_governance::canonical_digest(&value).unwrap(),
        cognigraph_governance::digest_bytes(&governance)
    );
    let mut record: Value = value.clone();
    record["_key"] = "k".into();
    record["record_digest"] = "ignored".into();
    assert_eq!(
        record_digest(&record, "record_digest").unwrap(),
        digest_bytes(&bytes)
    );
}

#[test]
fn keys_that_collide_after_normalisation_are_still_refused() {
    let value = serde_json::json!({"e\u{301}": 1, "\u{e9}": 2});
    assert!(canonical_digest(&value).is_err());
    assert!(canonical_json_bytes(&value).is_err());
    assert!(cognigraph_governance::canonical_digest(&value).is_err());
}
