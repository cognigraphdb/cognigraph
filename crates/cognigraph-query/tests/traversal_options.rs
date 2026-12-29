//! `OPTIONS { minConfidence, uniqueVertices }` on a traversal: what it
//! accepts, what it refuses and says, and what the in-memory engine returns.
//! `traversal_options.rs` in the Native crate holds both engines to the same
//! rows.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_and_plan, parse_query};
use serde_json::{Value, json};

/// `n/a` reaches `c` by a weak edge and by two longer ways, and `b` by two
/// parallel edges. Rows are not in key order on purpose.
fn data() -> InMemoryDataset {
    let edge = |key: &str, from: &str, to: &str, confidence: Value| {
        let mut edge = json!({"_key": key, "_id": format!("rel/{key}"),
            "_from": format!("n/{from}"), "_to": format!("n/{to}")});
        if !confidence.is_null() {
            edge["confidence"] = confidence;
        }
        edge
    };
    let vertex = |key: &str| json!({"_key": key, "_id": format!("n/{key}"), "from": "n/a"});
    InMemoryDataset::new()
        .with_collection("n", ["a", "b", "c", "d", "e"].map(vertex).to_vec())
        .with_collection(
            "rel",
            vec![
                edge("7", "c", "a", json!(1)),
                edge("6", "c", "e", json!("high")),
                edge("5", "d", "c", Value::Null),
                edge("4", "a", "d", json!(0.7)),
                edge("3", "b", "c", json!(0.9)),
                edge("2", "a", "b", json!(0.9)),
                edge("1", "a", "b", json!(0.2)),
            ],
        )
        .with_collection("options", vec![json!({"_key": "o", "_id": "options/o"})])
}

fn try_run(query: &str, binds: Value) -> Result<Vec<Value>, String> {
    let binds: HashMap<String, Value> = binds.as_object().unwrap().clone().into_iter().collect();
    parse_and_execute(query, &data(), &binds).map_err(|e| e.to_string())
}

fn run(query: &str) -> Value {
    json!(try_run(query, json!({})).unwrap_or_else(|e| panic!("{query}: {e}")))
}

fn refusal(query: &str) -> String {
    match parse_and_plan(query) {
        Ok(_) => panic!("{query} was accepted"),
        Err(e) => e.to_string(),
    }
}

/// The vertices and last edges of a traversal from `n/a`, in the order found.
fn from_a(range: &str, options: &str) -> Value {
    run(&format!(
        r#"FOR v, e IN {range} OUTBOUND "n/a" rel {options} RETURN CONCAT(v._key, e._key)"#
    ))
}

#[test]
fn a_minimum_confidence_holds_for_every_edge_of_a_path() {
    // Without it `c` is also reached through edge 1.
    assert_eq!(
        from_a("2..2", ""),
        json!(["c3", "c3", "c5"]),
        "every path, over weak edges too"
    );
    assert_eq!(
        from_a("2..2", "OPTIONS { minConfidence: 0.7 }"),
        json!(["c3", "c5"])
    );
    assert_eq!(
        from_a("2..2", "OPTIONS { minConfidence: 0.8 }"),
        json!(["c3"])
    );
    // A missing or non-numeric confidence counts as 1.
    assert_eq!(
        from_a("1..3", "OPTIONS { minConfidence: 0.7 }"),
        json!(["b2", "d4", "c3", "c5", "e6", "e6"])
    );
    assert_eq!(from_a("1..3", "OPTIONS { minConfidence: 0.91 }"), json!([]));
    // Depth zero has no edge to fail.
    assert_eq!(
        from_a("0..1", "OPTIONS { minConfidence: 1.5 }"),
        json!(["a"])
    );
    // Zero is a number, and so is one below it.
    assert_eq!(
        from_a("1..1", "OPTIONS { minConfidence: -0.5 }"),
        json!(["b1", "b2", "d4"])
    );
}

#[test]
fn unique_vertices_returns_each_vertex_once_by_its_best_shortest_path() {
    let global = r#"OPTIONS { uniqueVertices: "global" }"#;
    // `b` by the better of two parallel edges, `c` through `b`: 0.9 * 0.9 is
    // more than 0.7 * 1. The start is not returned again.
    assert_eq!(from_a("1..5", global), json!(["b2", "d4", "c3", "e6"]));
    assert_eq!(from_a("0..5", global), json!(["a", "b2", "d4", "c3", "e6"]));
    // A vertex nearer than the minimum depth is not returned at a longer one.
    assert_eq!(from_a("2..5", global), json!(["c3", "e6"]));
    assert_eq!(from_a("4..5", global), json!([]));
    // An edge below the minimum reaches nothing, so another path is kept.
    assert_eq!(
        from_a(
            "1..5",
            r#"OPTIONS { minConfidence: 1, uniqueVertices: "global" }"#
        ),
        json!([])
    );
    assert_eq!(
        from_a("1..5", r#"OPTIONS { "uniqueVertices": "path" }"#),
        from_a("1..5", "")
    );
    assert_eq!(from_a("1..5", "OPTIONS {}"), from_a("1..5", ""));

    let paths = run(
        r#"FOR v, e, p IN 2..2 OUTBOUND "n/a" rel OPTIONS { uniqueVertices: "global" }
           RETURN { depth: p.depth, score: ROUND(p.score * 10000),
                    vertices: (FOR x IN p.vertices RETURN x._key),
                    edges: (FOR x IN p.edges RETURN x._key) }"#,
    );
    assert_eq!(
        paths,
        json!([{"depth": 2, "score": 5184.0, "vertices": ["a", "b", "c"], "edges": ["2", "3"]}])
    );
}

#[test]
fn a_depth_one_filter_keeps_the_vertices_its_best_edge_passes() {
    // The filter is applied by the traversal itself at `1..1`; the edge kept
    // for `b` is its best one, so doing so drops no vertex and adds none.
    for (least, wanted) in [
        (0.1, json!(["b2", "d4"])),
        (0.8, json!(["b2"])),
        (0.95, json!([])),
    ] {
        let query = format!(
            r#"FOR v, e IN 1..1 OUTBOUND "n/a" rel OPTIONS {{ uniqueVertices: "global" }}
               FILTER e.confidence >= {least} RETURN CONCAT(v._key, e._key)"#
        );
        assert_eq!(run(&query), wanted, "{least}");
    }
}

#[test]
fn any_direction_takes_outbound_edges_first() {
    assert_eq!(
        run(r#"FOR v, e IN 1..1 ANY "n/a" rel RETURN CONCAT(v._key, e._key)"#),
        json!(["b1", "b2", "d4", "c7"])
    );
    assert_eq!(
        run(
            r#"FOR v, e IN 1..4 ANY "n/c" rel OPTIONS { uniqueVertices: "global" }
               RETURN CONCAT(v._key, e._key)"#
        ),
        json!(["e6", "a7", "b3", "d5"])
    );
}

#[test]
fn options_can_be_bound_and_stand_in_later_loops_and_subqueries() {
    let query = r#"FOR v IN 1..5 OUTBOUND "n/a" rel
                   options { minConfidence: @least, uniqueVertices: @unique } RETURN v._key"#;
    assert_eq!(
        try_run(query, json!({"least": 0.8, "unique": "global"})).unwrap(),
        [json!("b"), json!("c"), json!("e")]
    );
    assert_eq!(
        try_run(query, json!({"least": 0.8, "unique": "path"})).unwrap(),
        [json!("b"), json!("c"), json!("e")]
    );
    assert!(
        try_run(query, json!({"least": 0.8})).is_err(),
        "a bind is missing"
    );

    let per_row = r#"FOR s IN n FILTER s._key IN ["a", "b"]
        FOR v IN 1..5 OUTBOUND s._id rel OPTIONS { minConfidence: 0.8, uniqueVertices: "global" }
        RETURN CONCAT(s._key, v._key)"#;
    assert_eq!(run(per_row), json!(["ab", "ac", "ae", "bc", "be", "ba"]));
    let nested = r#"FOR s IN n FILTER s._key IN ["a", "b"]
        LET found = (FOR v IN 1..5 OUTBOUND s._id rel OPTIONS { uniqueVertices: "global" }
                     RETURN v._key)
        RETURN found"#;
    assert_eq!(
        run(nested),
        json!([["b", "d", "c", "e"], ["c", "e", "a", "d"]])
    );
}

#[test]
fn an_option_that_is_unknown_repeated_or_not_a_constant_is_refused() {
    let with = |options: &str| {
        refusal(&format!(
            r#"FOR s IN n FOR v IN 1..2 OUTBOUND "n/a" rel OPTIONS {options} RETURN v"#
        ))
    };
    for name in ["order", "minconfidence", "min_confidence", "UNIQUEVERTICES"] {
        assert_eq!(
            with(&format!("{{ {name}: \"bfs\" }}")),
            format!(
                "unknown traversal option `{name}`; the options are `minConfidence`, `uniqueVertices` and, with `TO`, `prefer` and `k`"
            )
        );
    }
    assert_eq!(
        with("{ minConfidence: 0.1, minConfidence: 0.9 }"),
        "object field `minConfidence` is declared more than once"
    );
    for value in [
        r#""0.8""#,
        "null",
        "true",
        "0.4 + 0.4",
        "s.least",
        "[1]",
        "(FOR x IN n RETURN 1)",
    ] {
        assert_eq!(
            with(&format!("{{ minConfidence: {value} }}")),
            "traversal option `minConfidence` takes a number or a bind variable",
            "{value}"
        );
    }
    for value in [r#""none""#, r#""Global""#, "1", "true", "null", "s.kind"] {
        assert_eq!(
            with(&format!("{{ uniqueVertices: {value} }}")),
            r#"traversal option `uniqueVertices` takes "path", "global" or a bind variable"#,
            "{value}"
        );
    }
    // A short form names a variable, which is no constant either.
    assert_eq!(
        with("{ minConfidence }"),
        "traversal option `minConfidence` takes a number or a bind variable"
    );
}

#[test]
fn a_bound_option_of_the_wrong_kind_is_refused_before_the_traversal() {
    let query = r#"FOR s IN n FOR v IN 1..2 OUTBOUND s._id rel
                   OPTIONS { minConfidence: @least, uniqueVertices: @unique } RETURN v"#;
    for value in [json!(null), json!("0.8"), json!([0.8]), json!(true)] {
        assert_eq!(
            try_run(query, json!({"least": value, "unique": "path"})).unwrap_err(),
            "traversal option `minConfidence` takes a number or a bind variable",
            "{value}"
        );
    }
    for value in [json!(null), json!("none"), json!(1), json!(["global"])] {
        assert_eq!(
            try_run(query, json!({"least": 0.8, "unique": value})).unwrap_err(),
            r#"traversal option `uniqueVertices` takes "path", "global" or a bind variable"#,
            "{value}"
        );
    }
}

#[test]
fn options_is_still_a_name() {
    // A collection, a variable and a field, as before the clause existed.
    assert_eq!(
        run("FOR options IN options RETURN options._key"),
        json!(["o"])
    );
    assert_eq!(
        run(r#"LET options = { options: 1 } RETURN options.options"#),
        json!([1])
    );
    let parsed = parse_query(r#"FOR v IN 1..1 OUTBOUND @s options RETURN v"#).unwrap();
    assert!(parsed.referenced_collections().into_iter().eq(["options"]));
    let parsed = parse_query(r#"FOR v IN 1..1 OUTBOUND @s options OPTIONS {} RETURN v"#).unwrap();
    assert!(parsed.referenced_collections().into_iter().eq(["options"]));
}

#[test]
fn explain_shows_the_options() {
    let source = |options: &str, binds: Value| {
        let query = format!(
            r#"EXPLAIN FOR v, e IN 1..1 OUTBOUND "n/a" rel {options}
               FILTER e.confidence >= 0.5 RETURN v"#
        );
        try_run(&query, binds).unwrap()[0]["sources"][0].clone()
    };
    let plain = source("", json!({}));
    assert_eq!(plain["min_confidence"], Value::Null);
    assert_eq!(plain["unique_vertices"], "path");
    let given = source(
        r#"OPTIONS { minConfidence: 0.8, uniqueVertices: "global" }"#,
        json!({}),
    );
    assert_eq!(given["min_confidence"], "0.8");
    assert_eq!(given["unique_vertices"], "global");
    assert_eq!(
        given["min_confidence_pushdown"],
        plain["min_confidence_pushdown"]
    );
    let bound = source(
        "OPTIONS { minConfidence: @least, uniqueVertices: @unique }",
        json!({"least": 0.8, "unique": "global"}),
    );
    assert_eq!(bound["min_confidence"], "@least");
    assert_eq!(bound["unique_vertices"], "@unique");
}

#[test]
fn a_syntax_error_in_the_options_is_reported_where_it_stands() {
    for (query, wanted) in [
        (
            r#"FOR v IN 1..1 OUTBOUND @s rel OPTIONS RETURN v"#,
            "RETURN",
        ),
        (
            r#"FOR v IN 1..1 OUTBOUND @s rel OPTIONS { minConfidence 1 } RETURN v"#,
            "`1`",
        ),
        (
            r#"FOR v IN 1..1 OUTBOUND @s rel OPTONS { minConfidence: 1 } RETURN v"#,
            "OPTIONS",
        ),
        (
            r#"FOR d IN n OPTIONS { minConfidence: 1 } RETURN d"#,
            "OPTIONS",
        ),
    ] {
        let message = parse_query(query).unwrap_err().to_string();
        assert!(message.contains(wanted), "{query}: {message}");
    }
}
