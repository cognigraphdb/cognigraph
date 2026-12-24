//! A traversal over several edge collections, `OUTBOUND start rel, INBOUND
//! part`: what it accepts, what it refuses and says, and what the in-memory
//! engine returns. `edge_collections.rs` in the Native crate holds both
//! engines to the same rows.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_and_plan, parse_query};
use serde_json::{Value, json};

/// `a` leads to `b` by `rel` and `b` to `c` by `part`; `part` also leads from
/// `d` to `a`. Both collections have an edge with the key `1`, and rows are
/// not in key order on purpose.
fn data() -> InMemoryDataset {
    let edge = |collection: &str, key: &str, from: &str, to: &str, confidence: f64| {
        json!({"_key": key, "_id": format!("{collection}/{key}"), "confidence": confidence,
            "_from": format!("n/{from}"), "_to": format!("n/{to}")})
    };
    let vertex = |key: &str| json!({"_key": key, "_id": format!("n/{key}")});
    InMemoryDataset::new()
        .with_collection("n", ["a", "b", "c", "d", "e"].map(vertex).to_vec())
        .with_collection(
            "rel",
            vec![
                edge("rel", "3", "c", "e", 0.9),
                edge("rel", "1", "a", "b", 0.5),
            ],
        )
        .with_collection(
            "part",
            vec![
                edge("part", "2", "d", "a", 0.8),
                edge("part", "1", "b", "c", 0.6),
                edge("part", "0", "a", "b", 0.5),
            ],
        )
        .with_collection("none", vec![])
        .with_collection("options", vec![edge("options", "9", "a", "e", 1.0)])
        .with_collection("part of", vec![edge("part of", "9", "a", "d", 1.0)])
}

fn try_run(query: &str) -> Result<Vec<Value>, String> {
    parse_and_execute(query, &data(), &HashMap::new()).map_err(|e| e.to_string())
}

/// The paths from `n/a`, each as the ids of its edges, in the order found.
fn paths(range: &str, edges: &str) -> Vec<String> {
    let query = format!(r#"FOR v, e, p IN {range} {edges} RETURN (FOR x IN p.edges RETURN x._id)"#);
    let rows = try_run(&query).unwrap_or_else(|error| panic!("{query}: {error}"));
    let ids = |row: &Value| {
        let ids = row.as_array().unwrap().iter();
        ids.map(|id| id.as_str().unwrap())
            .collect::<Vec<_>>()
            .join(" ")
    };
    rows.iter().map(ids).collect()
}

fn refusal(query: &str) -> String {
    match parse_and_plan(query) {
        Ok(_) => panic!("{query} was accepted"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_path_may_change_between_the_listed_collections() {
    assert_eq!(
        paths("1..3", r#"OUTBOUND "n/a" rel, part"#),
        [
            "rel/1",
            "part/0",
            "rel/1 part/1",
            "part/0 part/1",
            "rel/1 part/1 rel/3",
            "part/0 part/1 rel/3"
        ]
    );
    // Alone, neither gets that far.
    assert_eq!(paths("1..3", r#"OUTBOUND "n/a" rel"#), ["rel/1"]);
    assert_eq!(
        paths("1..3", r#"OUTBOUND "n/a" part"#),
        ["part/0", "part/0 part/1"]
    );
    // One without edges adds nothing.
    assert_eq!(paths("1..3", r#"OUTBOUND "n/a" none, rel"#), ["rel/1"]);
}

#[test]
fn collections_are_followed_in_the_order_listed() {
    assert_eq!(
        paths("1..1", r#"OUTBOUND "n/a" part, rel"#),
        ["part/0", "rel/1"]
    );
    assert_eq!(
        paths("1..1", r#"OUTBOUND "n/a" rel, part"#),
        ["rel/1", "part/0"]
    );
    // In any direction a collection is finished before the next one begins.
    assert_eq!(
        paths("1..1", r#"ANY "n/a" part, rel"#),
        ["part/0", "part/2", "rel/1"]
    );
}

#[test]
fn a_collection_may_have_a_direction_of_its_own() {
    assert_eq!(
        paths("1..2", r#"OUTBOUND "n/a" rel, INBOUND part"#),
        ["rel/1", "part/2"]
    );
    // The first may have one too, and the others keep the one of the range.
    assert_eq!(
        paths("1..1", r#"OUTBOUND "n/a" INBOUND rel, part"#),
        ["part/0"]
    );
    assert_eq!(
        paths("1..1", r#"INBOUND "n/a" outbound rel, part"#),
        ["rel/1", "part/2"]
    );
    assert_eq!(
        paths("1..1", r#"OUTBOUND "n/a" rel, ANY part"#),
        ["rel/1", "part/0", "part/2"]
    );
    // Said again, it changes nothing.
    assert_eq!(
        paths("1..3", r#"OUTBOUND "n/a" OUTBOUND rel, OUTBOUND part"#),
        paths("1..3", r#"OUTBOUND "n/a" rel, part"#)
    );
}

#[test]
fn equal_keys_in_two_collections_are_two_edges() {
    let query = r#"FOR v, e, p IN 2..2 OUTBOUND "n/a" rel, part FILTER p.edges[0]._id == "rel/1"
        RETURN [(FOR x IN p.edges RETURN x._id), (FOR x IN p.vertices RETURN x._key),
                ROUND(p.score * 10000)]"#;
    assert_eq!(
        try_run(query).unwrap(),
        [json!([["rel/1", "part/1"], ["a", "b", "c"], 1920.0])]
    );
}

#[test]
fn options_hold_for_every_collection() {
    // `b` by the first of two equal edges, which depends on the order.
    let global = r#"OPTIONS { uniqueVertices: "global" }"#;
    assert_eq!(
        paths("1..3", &format!(r#"OUTBOUND "n/a" part, rel {global}"#)),
        ["part/0", "part/0 part/1", "part/0 part/1 rel/3"]
    );
    assert_eq!(
        paths("1..3", &format!(r#"OUTBOUND "n/a" rel, part {global}"#)),
        ["rel/1", "rel/1 part/1", "rel/1 part/1 rel/3"]
    );
    assert_eq!(
        paths(
            "1..3",
            r#"ANY "n/a" rel, part OPTIONS { minConfidence: 0.6 }"#
        ),
        ["part/2"]
    );
}

#[test]
fn a_name_may_be_quoted_or_a_word_of_the_clause() {
    assert_eq!(
        paths("1..1", r#"OUTBOUND "n/a" `part of`, rel"#),
        ["part of/9", "rel/1"]
    );
    // `options` is a name here and the word there.
    assert_eq!(
        paths("1..1", r#"OUTBOUND "n/a" rel, options"#),
        ["rel/1", "options/9"]
    );
    assert_eq!(
        paths(
            "1..1",
            r#"OUTBOUND "n/a" rel, options OPTIONS { minConfidence: 1 }"#
        ),
        ["options/9"]
    );
}

#[test]
fn it_may_start_from_a_row_and_stand_in_a_subquery() {
    let query = r#"FOR s IN n FILTER s._key IN ["a", "c"]
        LET near = (FOR v, e IN 1..1 ANY s._id rel, OUTBOUND part RETURN e._id)
        FOR v IN 1..1 INBOUND s._id rel, part RETURN [s._key, near, v._key]"#;
    assert_eq!(
        try_run(query).unwrap(),
        [
            json!(["a", ["rel/1", "part/0"], "d"]),
            json!(["c", ["rel/3"], "b"])
        ]
    );
}

#[test]
fn a_collection_listed_twice_is_refused() {
    for edges in [
        "rel, rel",
        "rel, part, rel",
        "rel, `rel`",
        "rel, INBOUND rel",
        "OUTBOUND rel, ANY rel",
    ] {
        assert_eq!(
            refusal(&format!(r#"FOR v IN 1..2 OUTBOUND "n/a" {edges} RETURN v"#)),
            "edge collection `rel` is listed more than once in a traversal; list it once, \
             with `ANY` to follow it in both directions",
            "{edges}"
        );
    }
    // Two traversals of one query are two lists, and names keep their case.
    let twice = r#"FOR v IN 1..1 OUTBOUND "n/a" rel FOR w IN 1..1 OUTBOUND v._id rel, part
                   RETURN w._key"#;
    assert_eq!(try_run(twice).unwrap(), [json!("c")]);
    assert!(parse_and_plan(r#"FOR v IN 1..2 OUTBOUND "n/a" rel, REL RETURN v"#).is_ok());
}

#[test]
fn a_collection_that_does_not_exist_is_an_error_wherever_it_stands() {
    for edges in ["rel, gone", "gone, rel"] {
        let error = try_run(&format!(r#"FOR v IN 1..1 OUTBOUND "n/a" {edges} RETURN v"#));
        assert!(
            error.as_ref().is_err_and(|e| e.contains("gone")),
            "{error:?}"
        );
    }
}

#[test]
fn a_list_with_a_mark_or_name_missing_does_not_parse() {
    for edges in [
        "rel,",
        ", rel",
        "rel,, part",
        "rel part",
        "rel INBOUND part",
        "rel, INBOUND",
        "rel, INBOUND ANY part",
        "rel, 1",
        r#"rel, "part""#,
        "rel, @part",
        "rel, limit",
        "[rel, part]",
        "",
    ] {
        let query = format!(r#"FOR v IN 1..2 OUTBOUND "n/a" {edges} RETURN v"#);
        assert!(parse_query(&query).is_err(), "{query}");
    }
}

#[test]
fn every_collection_is_reported_to_the_access_checks() {
    for (query, wanted) in [
        (
            r#"FOR v IN 1..2 OUTBOUND "n/a" rel, INBOUND _users, `part of` RETURN v"#,
            vec!["_users", "part of", "rel"],
        ),
        (
            r#"FOR s IN n LET x = (FOR v IN 1..1 ANY s._id rel, _tokens RETURN v) RETURN x"#,
            vec!["_tokens", "n", "rel"],
        ),
        // A variable of that name does not hide the collection.
        (
            r#"LET _users = 1 FOR v IN 1..2 OUTBOUND "n/a" rel, _users RETURN v"#,
            vec!["_users", "rel"],
        ),
    ] {
        let found = parse_query(query).unwrap().referenced_collections();
        assert_eq!(found.into_iter().collect::<Vec<_>>(), wanted, "{query}");
    }
}

#[test]
fn explain_shows_each_collection_with_its_direction() {
    let edges = |query: &str| {
        let plan = try_run(query).unwrap_or_else(|error| panic!("{query}: {error}"));
        plan[0]["sources"][0]["edges"].clone()
    };
    assert_eq!(
        edges(r#"EXPLAIN FOR v IN 1..2 OUTBOUND "n/a" rel, INBOUND part, any `part of` RETURN v"#),
        json!([
            {"collection": "rel", "direction": "OUTBOUND"},
            {"collection": "part", "direction": "INBOUND"},
            {"collection": "part of", "direction": "ANY"}
        ])
    );
    assert_eq!(
        edges(r#"EXPLAIN FOR v IN 1..2 ANY "n/a" rel RETURN v"#),
        json!([{"collection": "rel", "direction": "ANY"}])
    );
}
