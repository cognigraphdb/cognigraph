//! A name between backticks may be any text, so every collection and field a
//! store can hold has a spelling. Quoting is only spelling: the query that
//! comes out is the one the plain name gives.

use std::collections::HashMap;

use cognigraph_query::{
    ForClause, InMemoryDataset, MutationClause, Query, parse_and_execute, parse_and_plan,
    parse_query,
};
use serde_json::{Value, json};

fn run(query: &str, data: &InMemoryDataset) -> Vec<Value> {
    parse_and_execute(query, data, &HashMap::new()).unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// The same query, whatever text it was read from.
fn assert_same(left: &str, right: &str) {
    let parse =
        |query: &str| -> Query { parse_query(query).unwrap_or_else(|e| panic!("{query}: {e}")) };
    assert_eq!(parse(left), parse(right), "{left}\n{right}");
}

#[test]
fn a_collection_with_any_name_is_read() {
    for name in [
        "my-items", "2026", "for", "FILTER", "a b", "Zoë", "a`b", "x.y", "\"q\"",
    ] {
        let data = InMemoryDataset::new().with_collection(name, vec![json!({"v": 1})]);
        let quoted = name.replace('`', "``");
        let query = format!("FOR d IN `{quoted}` RETURN d.v");
        assert_eq!(run(&query, &data), [json!(1)], "{query}");
        let subquery = format!("RETURN LENGTH((FOR d IN `{quoted}` RETURN 1))");
        assert_eq!(run(&subquery, &data), [json!(1)], "{subquery}");
    }
}

#[test]
fn every_clause_takes_a_quoted_collection() {
    for (query, plain) in [
        ("FOR d IN `items` RETURN d", "FOR d IN items RETURN d"),
        (
            "FOR v IN VECTOR_SEARCH(`items`, @v) LIMIT 1 RETURN v",
            "FOR v IN VECTOR_SEARCH(items, @v) LIMIT 1 RETURN v",
        ),
        (
            "FOR v, e IN 1..2 OUTBOUND \"a/1\" `links` RETURN v",
            "FOR v, e IN 1..2 OUTBOUND \"a/1\" links RETURN v",
        ),
        ("INSERT { a: 1 } INTO `items`", "INSERT { a: 1 } INTO items"),
        (
            "UPDATE \"k\" WITH { a: 1 } IN `items`",
            "UPDATE \"k\" WITH { a: 1 } IN items",
        ),
        (
            "REPLACE \"k\" WITH { a: 1 } IN `items`",
            "REPLACE \"k\" WITH { a: 1 } IN items",
        ),
        ("REMOVE \"k\" IN `items`", "REMOVE \"k\" IN items"),
        (
            "UPSERT { a: 1 } INSERT { a: 1 } UPDATE { b: 2 } IN `items`",
            "UPSERT { a: 1 } INSERT { a: 1 } UPDATE { b: 2 } IN items",
        ),
    ] {
        assert_same(query, plain);
        // And a name no plain spelling has.
        let query = query
            .replace("`items`", "`my-items`")
            .replace("`links`", "`my-links`");
        let parsed = parse_query(&query).unwrap_or_else(|e| panic!("{query}: {e}"));
        let names: Vec<String> = parsed.referenced_collections().into_iter().collect();
        assert!(
            names == ["my-items"] || names == ["my-links"],
            "{query}: {names:?}"
        );
    }
}

/// What a guard reads is the name itself, so quoting cannot step around it.
#[test]
fn a_quoted_name_is_reported_without_its_quotes() {
    let query = parse_query(
        "FOR a IN `_system` LET n = (FOR b IN `_users` RETURN b) INSERT { n } INTO `_audit`",
    )
    .unwrap();
    let names: Vec<String> = query.referenced_collections().into_iter().collect();
    assert_eq!(names, ["_audit", "_system", "_users"]);
    assert!(matches!(
        query.mutation,
        Some(MutationClause::Insert { ref collection, .. }) if collection == "_audit"
    ));
}

#[test]
fn quoted_bracketed_and_plain_fields_are_one_path() {
    for (left, right) in [
        ("d.`title`", "d.title"),
        ("d[\"title\"]", "d.title"),
        ("d[\"meta\"].source[\"name\"]", "d.meta.source.name"),
        ("d.`meta`.`source`", "d.meta.source"),
        ("d.`first-name`", "d[\"first-name\"]"),
        ("d.meta.`a.b`", "d.meta[\"a.b\"]"),
        ("d[\"caf\\u00e9\"]", "d.`café`"),
        ("`d`.title", "d.title"),
        ("FIRST(d.xs).`k`", "FIRST(d.xs)[\"k\"]"),
    ] {
        assert_same(
            &format!("FOR d IN c FILTER {left} == 1 SORT {left} RETURN {{ v: {left} }}"),
            &format!("FOR d IN c FILTER {right} == 1 SORT {right} RETURN {{ v: {right} }}"),
        );
    }
}

#[test]
fn a_field_with_any_name_is_filtered_sorted_grouped_and_joined() {
    let data = InMemoryDataset::new().with_collection(
        "c",
        vec![
            json!({"_key": "1", "first-name": "Zed", "2nd": {"a b": 1}, "ref": 2}),
            json!({"_key": "2", "first-name": "Ann", "2nd": {"a b": 2}, "ref": 1}),
        ],
    );
    for (query, expected) in [
        (
            "FOR d IN c SORT d.`first-name` RETURN d[\"first-name\"]",
            json!(["Ann", "Zed"]),
        ),
        (
            "FOR d IN c FILTER d[\"first-name\"] == \"Ann\" RETURN d._key",
            json!(["2"]),
        ),
        (
            "FOR a IN c FOR b IN c FILTER b.`2nd`.`a b` == a.ref RETURN [a._key, b._key]",
            json!([["1", "2"], ["2", "1"]]),
        ),
        (
            "FOR d IN c COLLECT n = d.`2nd`[\"a b\"] AGGREGATE m = MAX(d.`first-name`) RETURN [n, m]",
            json!([[1, "Zed"], [2, "Ann"]]),
        ),
    ] {
        assert_eq!(Value::Array(run(query, &data)), expected, "{query}");
    }
}

#[test]
fn an_object_key_may_be_a_string_or_a_quoted_name() {
    let data = InMemoryDataset::new();
    for (query, expected) in [
        ("RETURN { \"first-name\": 1 }", json!({"first-name": 1})),
        ("RETURN { `first-name`: 1 }", json!({"first-name": 1})),
        (
            "RETURN { \"a\\\"b\\n\": 1, for: 2 }",
            json!({"a\"b\n": 1, "for": 2}),
        ),
        ("RETURN { \"\": 1 }", json!({"": 1})),
        ("LET x = 5 RETURN { `x` }", json!({"x": 5})),
        (
            "RETURN { \"a\": { \"b c\": [1] } }",
            json!({"a": {"b c": [1]}}),
        ),
    ] {
        assert_eq!(run(query, &data), [expected], "{query}");
    }
    // One key twice is refused however it is spelled; a string alone is no key.
    for query in [
        "RETURN { a: 1, \"a\": 2 }",
        "RETURN { `a`: 1, a: 2 }",
        "RETURN { \"a\" }",
        "RETURN { 1: 2 }",
    ] {
        assert!(parse_and_plan(query).is_err(), "{query}");
    }
}

#[test]
fn a_reserved_word_names_a_collection_only_between_backticks() {
    for query in [
        "FOR d IN for RETURN d",
        "FOR d IN Limit RETURN d",
        "INSERT { a: 1 } INTO return",
        "REMOVE \"k\" IN Filter",
        "FOR v IN 1..1 OUTBOUND \"a/1\" sort RETURN v",
        "FOR v IN 1..1 OUTBOUND \"a/1\" e, sort RETURN v",
        "FOR v IN 1..1 OUTBOUND \"a/1\" e, INBOUND sort RETURN v",
    ] {
        let error = parse_and_plan(query).expect_err(query).to_string();
        assert!(error.contains("reserved"), "{query}: {error}");
        assert!(error.contains("backticks"), "{query}: {error}");
    }
    let query = "FOR v IN VECTOR_SEARCH(count, @v) LIMIT 1 RETURN v";
    let error = parse_and_plan(query).expect_err(query).to_string();
    assert!(error.ends_with("`count` is a reserved word"), "{error}");
    parse_and_plan("FOR v IN VECTOR_SEARCH(`count`, @v) LIMIT 1 RETURN v").unwrap();
    assert!(matches!(
        parse_query("FOR d IN `for` RETURN d").unwrap().body.as_slice(),
        [cognigraph_query::BodyClause::For(ForClause::Collection { collection, .. })]
            if collection == "for"
    ));
}

/// The engine names a lifted subquery and an unnamed edge or path with a `$`,
/// which no plain name can hold. A quoted one could, and would read them.
#[test]
fn a_quoted_name_cannot_reach_a_binding_of_the_engine() {
    for query in [
        "RETURN [LENGTH((FOR d IN c RETURN 1)), `$sq0`]",
        "FOR x IN `$sq0` RETURN x",
        "FOR v IN 1..1 OUTBOUND \"a/1\" e RETURN `$edge_v`",
        "FOR v IN 1..1 OUTBOUND \"a/1\" e RETURN `$path_v`.edges",
        "RETURN { `$sq0` }",
    ] {
        let error = parse_and_plan(query).expect_err(query).to_string();
        assert!(error.contains('$'), "{query}: {error}");
    }
    // A field may hold a `$`: nothing of the engine's is a field.
    let data = InMemoryDataset::new().with_collection("c", vec![json!({"$sq0": 7})]);
    assert_eq!(run("FOR d IN c RETURN d.`$sq0`", &data), [json!(7)]);
}

#[test]
fn a_broken_quote_is_refused() {
    for query in [
        "FOR d IN `` RETURN d",
        "FOR d IN `items RETURN d",
        "FOR d IN items RETURN d.``",
        "FOR `d` IN items RETURN 1",
        "RETURN `LENGTH`([1])",
        "FOR d IN items RETURN d.`a``",
    ] {
        assert!(parse_and_plan(query).is_err(), "{query}");
    }
}

/// Text between backticks is a name, whatever it holds: no bracket, operator
/// or comment in it counts towards the limits on the query's text.
#[test]
fn the_text_of_a_quoted_name_is_not_scanned() {
    let odd = "((((((((((((((((((((((((((((((((((((( // NOT NOT ? \" ";
    let data = InMemoryDataset::new().with_collection("c", vec![json!({odd: 1})]);
    assert_eq!(
        run(&format!("FOR d IN c RETURN d.`{odd}`"), &data),
        [json!(1)]
    );
}
