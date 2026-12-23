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
fn generated_prefixes_match_the_query_engine() {
    let source = include_str!("../../../cognigraph-query/src/ast.rs");
    let body = source
        .split("fn is_generated_var")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("is_generated_var body");
    let ours: BTreeSet<String> = GENERATED_PREFIXES.iter().map(|p| p.to_string()).collect();
    assert_eq!(ours, quoted(body));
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
fn only_names_nothing_can_use_and_owned_names_are_refused() {
    for (name, code) in [
        ("", "incompatible_collection_name"),
        ("a/b", "incompatible_collection_name"),
        ("a\0", "incompatible_collection_name"),
        ("$sq", "incompatible_collection_name"),
        ("$sq0", "incompatible_collection_name"),
        ("$edge_", "incompatible_collection_name"),
        ("$path_x", "incompatible_collection_name"),
        ("facts", "reserved_collection_name"),
    ] {
        assert_eq!(check(name).map(|p| p.code), Some(code), "{name:?}");
    }
    // Owned names are case-sensitive, like the server's lists, and so are the
    // prefixes of the variables CGQL generates.
    for name in [
        "Customers",
        "orders_2026",
        "a",
        "Facts",
        "order-lines",
        "9lives",
        "naïve",
        "COUNT",
        "Return",
        "filter",
        "a\n",
        " ",
        "`",
        "$",
        "$edge",
        "$path",
        "$SQ0",
        "x$sq0",
    ] {
        assert!(check(name).is_none(), "{name}");
    }
}
