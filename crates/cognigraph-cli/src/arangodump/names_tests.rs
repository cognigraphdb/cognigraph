use super::*;
use std::collections::BTreeSet;

fn quoted(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        let tail = &rest[start + 1..];
        let Some(end) = tail.find('"') else { break };
        found.insert(tail[..end].to_string());
        rest = &tail[end + 1..];
    }
    found
}

#[test]
fn reserved_words_match_the_cgql_validator() {
    let source = include_str!("../../../cognigraph-query/src/validation.rs");
    let body = source
        .split("fn is_reserved_word")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("is_reserved_word body");
    let expected: BTreeSet<String> = quoted(body)
        .iter()
        .map(|w| w.to_ascii_lowercase())
        .collect();
    let ours: BTreeSet<String> = RESERVED_WORDS.iter().map(|w| w.to_string()).collect();
    assert_eq!(ours, expected);
}

#[test]
fn every_managed_and_generated_collection_is_owned_by_the_server() {
    use cognigraph_core::snapshot::{GENERATED_COLLECTIONS, MANAGED_COLLECTIONS};
    for name in MANAGED_COLLECTIONS.iter().chain(&GENERATED_COLLECTIONS) {
        assert_eq!(
            check(name).map(|p| p.code),
            Some("reserved_collection_name"),
            "{name}"
        );
    }
    assert_eq!(MANAGED_COLLECTIONS.len() + GENERATED_COLLECTIONS.len(), 11);
}

#[test]
fn identifiers_reserved_words_and_owned_names() {
    for (name, code) in [
        ("order-lines", "incompatible_collection_name"),
        ("9lives", "incompatible_collection_name"),
        ("naïve", "incompatible_collection_name"),
        ("_graphs", "incompatible_collection_name"),
        ("", "incompatible_collection_name"),
        ("COUNT", "reserved_collection_name"),
        ("Return", "reserved_collection_name"),
        ("facts", "reserved_collection_name"),
    ] {
        assert_eq!(check(name).map(|p| p.code), Some(code), "{name}");
    }
    // Owned names are case-sensitive, like the server's lists.
    for name in ["Customers", "orders_2026", "a", "Facts"] {
        assert!(check(name).is_none(), "{name}");
    }
}
