//! The share of a query's term weight the index's vocabulary knows. Each
//! query term weighs its BM25 inverse document frequency; a term no document
//! holds weighs the most a term can.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;

fn index(rows: &[(&str, Value)], fields: &[&str]) -> TextIndex {
    let docs: BTreeMap<String, Value> = rows
        .iter()
        .map(|(key, doc)| ((*key).to_string(), doc.clone()))
        .collect();
    let fields: Vec<String> = fields.iter().map(|f| (*f).to_string()).collect();
    TextIndex::build(&docs, &fields, "v1", None, "coverage").unwrap()
}

fn plain(texts: &[&str]) -> TextIndex {
    let rows: Vec<(String, Value)> = texts
        .iter()
        .enumerate()
        .map(|(i, text)| (format!("d{i}"), json!({"a": text})))
        .collect();
    let rows: Vec<(&str, Value)> = rows.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    index(&rows, &["a"])
}

/// BM25's inverse document frequency for `df` of `n` documents.
fn idf(n: f64, df: f64) -> f64 {
    (1.0 + (n - df + 0.5) / (df + 0.5)).ln()
}

#[test]
fn every_term_indexed_is_full_coverage() {
    let index = plain(&["rust ownership", "cooking pasta", "rust pan"]);
    assert_eq!(index.term_coverage("Rust pasta"), 1.0);
}

#[test]
fn a_single_known_term_is_full_coverage() {
    let index = plain(&["rust ownership", "cooking pasta"]);
    assert_eq!(index.term_coverage("ownership"), 1.0);
}

#[test]
fn a_single_unknown_term_is_no_coverage() {
    let index = plain(&["rust ownership", "cooking pasta"]);
    assert_eq!(index.term_coverage("propriedade"), 0.0);
}

#[test]
fn no_term_indexed_is_no_coverage() {
    let index = plain(&["rust ownership", "cooking pasta"]);
    assert_eq!(index.term_coverage("massa cozida com sal"), 0.0);
}

#[test]
fn a_query_without_terms_is_no_coverage() {
    let index = plain(&["rust ownership"]);
    assert_eq!(index.term_coverage(""), 0.0);
    assert_eq!(index.term_coverage(" !? -- "), 0.0);
}

/// A word every document holds says little; a missing rare word says much.
/// The known word's weight against the whole query's weight is the share.
#[test]
fn terms_weigh_their_inverse_document_frequency() {
    let index = plain(&["the cat", "the dog", "the bird", "the fish"]);
    let known = idf(4.0, 4.0);
    let missing = idf(4.0, 0.0);
    let coverage = index.term_coverage("the zyzzyva");
    assert!(
        (coverage - known / (known + missing)).abs() < 1e-12,
        "{coverage}"
    );
    assert!(coverage < 0.05, "{coverage}");
}

/// Coverage is high when the distinctive words are known, even if a common
/// one is missing.
#[test]
fn a_known_rare_term_outweighs_a_missing_common_one() {
    let index = plain(&["the cat", "the dog", "the bird", "the fish"]);
    let coverage = index.term_coverage("cat zyzzyva");
    let expected = idf(4.0, 1.0) / (idf(4.0, 1.0) + idf(4.0, 0.0));
    assert!((coverage - expected).abs() < 1e-12, "{coverage}");
}

/// A term counts as known when any searched field holds it, at the weight
/// of the field where it is most common.
#[test]
fn a_term_in_any_searched_field_is_known() {
    let index = index(
        &[
            ("one", json!({"title": "aspirin", "content": "pain relief"})),
            (
                "two",
                json!({"title": "ibuprofen", "content": "pain fever"}),
            ),
        ],
        &["title", "content"],
    );
    assert_eq!(index.term_coverage("aspirin pain"), 1.0);
    let coverage = index.term_coverage("aspirin dor");
    let expected = idf(2.0, 1.0) / (idf(2.0, 1.0) + idf(2.0, 0.0));
    assert!((coverage - expected).abs() < 1e-12, "{coverage}");
}

/// A word repeated in the query counts every time, as the BM25 query
/// itself does.
#[test]
fn a_repeated_term_counts_each_time() {
    let index = plain(&["the cat", "the dog"]);
    let once = index.term_coverage("cat zyzzyva");
    let twice = index.term_coverage("cat cat zyzzyva");
    assert!(twice > once, "{once} {twice}");
}

#[test]
fn coverage_tokenizes_like_the_search() {
    let index = plain(&["anti-inflammatory tablets"]);
    assert_eq!(index.term_coverage("ANTI inflammatory, TABLETS!"), 1.0);
}
