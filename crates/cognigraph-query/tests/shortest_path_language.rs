//! `TO target` after the start of a traversal: where it may stand, what goes
//! with it, and what EXPLAIN shows. A collection may still be named `to`.

use std::collections::HashMap;

use cognigraph_query::{
    InMemoryDataset, ParseError, PlanSource, parse_and_execute, parse_and_plan, parse_query,
};
use serde_json::{Value, json};

/// The plan of a query, as JSON.
fn plan(query: &str) -> Value {
    let plan = parse_and_plan(query).unwrap_or_else(|error| panic!("{query}: {error}"));
    serde_json::to_value(plan).unwrap()
}

fn refusal(query: &str) -> String {
    match parse_and_plan(query) {
        Ok(_) => panic!("{query} was accepted"),
        Err(error) => error.to_string(),
    }
}

/// The traversals of a plan, in the order written.
fn traversals(plan: &Value) -> Vec<Value> {
    match plan {
        Value::Object(fields) => {
            let own = fields.get("Traversal").cloned();
            let inner = fields.values().flat_map(traversals);
            own.into_iter().chain(inner).collect()
        }
        Value::Array(items) => items.iter().flat_map(traversals).collect(),
        _ => Vec::new(),
    }
}

/// Start, target and edge collections of the only traversal of `query`.
fn ends(query: &str) -> (Value, Value, Vec<String>) {
    let found = traversals(&plan(query));
    let [one] = &found[..] else {
        panic!("{query}: {found:?}")
    };
    let edges = one["edges"].as_array().unwrap().iter();
    let names = edges.map(|edges| edges["collection"].as_str().unwrap().to_string());
    let target = one.get("target").cloned().unwrap_or(Value::Null);
    (one["start"].clone(), target, names.collect())
}

#[test]
fn a_target_stands_after_the_start() {
    let field = |path: [&str; 2]| json!({"Identifier": path});
    for (query, start, target) in [
        (
            "FOR v IN 1..5 OUTBOUND @a TO @b knows RETURN v",
            json!({"BindVar": "a"}),
            json!({"BindVar": "b"}),
        ),
        (
            "for v, e, p in 0..5 inbound \"n/a\" to \"n/b\" knows, OUTBOUND cites options \
             { prefer: \"score\", minConfidence: 0.5 } return p",
            json!({"String": "n/a"}),
            json!({"String": "n/b"}),
        ),
        (
            "FOR d IN n FOR v IN 1..100 ANY d.a TO d.b `to` RETURN v",
            field(["d", "a"]),
            field(["d", "b"]),
        ),
        // `ANY` belongs to the collection.
        (
            "FOR d IN n FOR v IN 1..1 OUTBOUND d TO d.b ANY knows RETURN v",
            json!({"Identifier": ["d"]}),
            field(["d", "b"]),
        ),
    ] {
        let (found_start, found_target, _) = ends(query);
        assert_eq!((found_start, found_target), (start, target), "{query}");
    }
    for query in [
        "FOR d IN n FOR v IN 1..5 OUTBOUND @a TO CONCAT(\"n/\", d.k) knows RETURN v",
        "FOR v IN 1..5 OUTBOUND @a TO (FOR d IN n RETURN d._id)[0] knows RETURN v",
        "FOR d IN n FOR v IN 1..5 OUTBOUND @a TO d.x ? d.y : d.z knows RETURN v",
        "FOR v IN 1..5 OUTBOUND @a TO @list[1] knows RETURN v",
    ] {
        assert_ne!(ends(query).1, Value::Null, "{query}");
        assert_eq!(ends(query).2, ["knows"], "{query}");
    }
}

/// Every query of before `TO` reads as it did: as with the name in backticks.
#[test]
fn a_collection_named_to_stays_one() {
    for after in [
        "RETURN v",
        ", knows RETURN v",
        ",knows RETURN v",
        "OPTIONS { minConfidence: 0.5 } RETURN v",
        "OPTIONS{ minConfidence: 0.5 } RETURN v",
        "FILTER (v.x > 1) RETURN v",
        "LET x = v.x RETURN x",
        "SORT v.x RETURN v",
        "LIMIT 3 RETURN v",
        "COLLECT x = v.x RETURN x",
        "COLLECT WITH COUNT INTO n RETURN n",
        "FOR x IN n RETURN x",
        "INSERT { k: v._key } INTO n",
        "UPDATE v._key WITH { x: 1 } IN n",
        "REPLACE v._key WITH { x: 1 } IN n",
        "REMOVE v._key IN n",
        "UPSERT { k: v._key } INSERT { k: 1 } UPDATE { k: 2 } IN n",
        "// TO @b\n RETURN v",
    ] {
        for name in ["to", "To", "TO"] {
            for start in ["\"n/a\"", "@a", "CONCAT(\"n/\", @a)"] {
                let plain = format!("FOR v IN 1..2 OUTBOUND {start} {name} {after}");
                let quoted = format!("FOR v IN 1..2 OUTBOUND {start} `{name}` {after}");
                assert_eq!(plan(&plain), plan(&quoted), "{plain}");
            }
        }
    }
    for query in [
        "FOR v IN 1..2 OUTBOUND @a ANY to RETURN v",
        "FOR v IN 1..2 OUTBOUND @a knows, to RETURN v",
        "FOR v IN 1..2 OUTBOUND @a knows, ANY to OPTIONS { minConfidence: 1 } RETURN v",
        "FOR x IN to RETURN x",
        "FOR to IN n RETURN to.to",
        "RETURN (FOR v IN 1..2 OUTBOUND @a to RETURN v)",
    ] {
        parse_and_plan(query).unwrap_or_else(|error| panic!("{query}: {error}"));
        assert!(!plan(query).to_string().contains("\"target\""), "{query}");
    }
}

#[test]
fn to_may_be_a_start_a_target_and_a_collection_at_once() {
    let bound = |rest: &str| {
        ends(&format!(
            "LET to = @x FOR v IN 1..2 OUTBOUND {rest} RETURN v"
        ))
    };
    let to = json!({"Identifier": ["to"]});
    let edges = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        bound("to TO to to"),
        (to.clone(), to.clone(), edges(&["to"]))
    );
    assert_eq!(bound("to to"), (to.clone(), Value::Null, edges(&["to"])));
    assert_eq!(
        bound("to TO to to, knows"),
        (to.clone(), to, edges(&["to", "knows"]))
    );
    // A word that begins a clause of a write names a target in backticks, and
    // `options` does without them.
    for name in ["`insert`", "`update`", "`remove`", "options"] {
        let query = format!(
            "FOR {name_} IN n FOR v IN 1..2 OUTBOUND @a TO {name}.id knows RETURN v",
            name_ = name.trim_matches('`')
        );
        let bare = name.trim_matches('`');
        assert_eq!(
            ends(&query).1,
            json!({"Identifier": [bare, "id"]}),
            "{query}"
        );
    }
}

const HOW_MANY: &str = "`k` takes a whole number from 1 to 100 or a bind variable";

#[test]
fn ranges_and_options_are_refused_by_name() {
    let query = |range: &str, to: &str, options: &str| {
        format!("FOR v IN {range} OUTBOUND @a {to} knows {options} RETURN v")
    };
    for (range, to, options, words) in [
        ("2..5", "TO @b", "", "`2..5`"),
        (
            "1..101",
            "TO @b",
            "",
            "maximum depth 101 exceeds configured maximum 100",
        ),
        (
            "1..11",
            "",
            "",
            "maximum depth 11 exceeds configured maximum 10",
        ),
        (
            "1..5",
            "",
            "OPTIONS { prefer: \"score\" }",
            "`prefer` needs a target",
        ),
        (
            "1..5",
            "TO @b",
            "OPTIONS { uniqueVertices: \"global\" }",
            "`uniqueVertices`",
        ),
        (
            "1..5",
            "TO @b",
            "OPTIONS { uniqueVertices: @u }",
            "`uniqueVertices`",
        ),
        (
            "1..5",
            "TO @b",
            "OPTIONS { prefer: \"best\" }",
            "`prefer` takes \"steps\", \"score\"",
        ),
        (
            "1..5",
            "TO @b",
            "OPTIONS { prefer: 1 }",
            "`prefer` takes \"steps\", \"score\"",
        ),
        (
            "1..5",
            "TO @b",
            "OPTIONS { prefer: \"steps\", prefer: \"score\" }",
            "`prefer`",
        ),
        (
            "1..5",
            "",
            "OPTIONS { k: 3 }",
            "`k` needs a target: it says how many paths to it are returned",
        ),
        ("1..5", "TO @b", "OPTIONS { k: 0 }", HOW_MANY),
        ("1..5", "TO @b", "OPTIONS { k: 101 }", HOW_MANY),
        ("1..5", "TO @b", "OPTIONS { k: -1 }", HOW_MANY),
        ("1..5", "TO @b", "OPTIONS { k: 2.5 }", HOW_MANY),
        ("1..5", "TO @b", "OPTIONS { k: \"3\" }", HOW_MANY),
        ("1..5", "TO @b", "OPTIONS { k: 1 + 2 }", HOW_MANY),
        ("1..5", "TO @b", "OPTIONS { k: 3, k: 3 }", "`k`"),
        (
            "1..5",
            "TO 5",
            "",
            "traversal target must be a document id string, got a number",
        ),
        (
            "1..5",
            "TO null",
            "",
            "traversal target must be a document id string, got null",
        ),
        (
            "1..5",
            "TO true",
            "",
            "traversal target must be a document id string, got a boolean",
        ),
        (
            "1..5",
            "TO [\"n/b\"]",
            "",
            "traversal target must be a document id string, got an array",
        ),
        (
            "1..5",
            "TO DOCUMENT(\"n/b\").ref",
            "",
            "neither reads a variable",
        ),
        ("1..5", "TO x", "", "`x` is not in scope"),
        ("1..5", "TO v", "", "`v` is not in scope"),
    ] {
        let query = query(range, to, options);
        let refused = refusal(&query);
        assert!(refused.contains(words), "{query}: {refused}");
    }
    for (range, to, options) in [
        ("0..0", "TO @b", ""),
        (
            "1..100",
            "TO @b",
            "OPTIONS { prefer: @how, minConfidence: @least }",
        ),
        ("1..5", "TO @b", "OPTIONS { k: 1 }"),
        ("1..5", "TO @b", "OPTIONS { k: 100, prefer: \"score\" }"),
        ("1..5", "TO @b", "OPTIONS { k: @many }"),
        ("1..10", "", ""),
    ] {
        let query = query(range, to, options);
        parse_and_plan(&query).unwrap_or_else(|error| panic!("{query}: {error}"));
    }
    // One end that reads a row is enough: then the other is evaluated there.
    parse_and_plan("FOR d IN n FOR v IN 1..5 OUTBOUND DOCUMENT(\"n/a\").ref TO d.b knows RETURN v")
        .unwrap();
}

#[test]
fn a_bound_option_of_a_wrong_kind_is_refused_before_the_run() {
    let run = |how: Value| {
        let binds = HashMap::from([("how".to_string(), how)]);
        let query =
            "FOR v IN 1..5 OUTBOUND \"n/a\" TO \"n/b\" knows OPTIONS { prefer: @how } RETURN v";
        let data = InMemoryDataset::new()
            .with_collection("n", vec![])
            .with_collection("knows", vec![]);
        parse_and_execute(query, &data, &binds).map_err(|error| error.to_string())
    };
    assert_eq!(run(json!("score")), Ok(vec![]));
    for wrong in [json!("best"), json!(1), Value::Null] {
        let refused = run(wrong.clone()).unwrap_err();
        assert!(refused.contains("`prefer` takes"), "{wrong}: {refused}");
    }
}

#[test]
fn a_bound_number_of_paths_is_checked_before_the_run() {
    let run = |ends: &str, many: Value| {
        let binds = HashMap::from([("many".to_string(), many)]);
        let query = format!("FOR v IN 1..5 OUTBOUND {ends} knows OPTIONS {{ k: @many }} RETURN v");
        let data = InMemoryDataset::new()
            .with_collection("n", vec![])
            .with_collection("knows", vec![]);
        parse_and_execute(&query, &data, &binds).map_err(|error| error.to_string())
    };
    for right in [1, 100] {
        assert_eq!(run("\"n/a\" TO \"n/b\"", json!(right)), Ok(vec![]));
    }
    for wrong in [json!(0), json!(101), json!(1.5), json!("1"), Value::Null] {
        let refused = run("\"n/a\" TO \"n/b\"", wrong.clone()).unwrap_err();
        assert!(refused.contains(HOW_MANY), "{wrong}: {refused}");
    }
}

#[test]
fn a_mutation_takes_a_bound_target_and_refuses_one_that_reads_a_row() {
    parse_and_plan("FOR v, e IN 1..5 OUTBOUND @a TO @b knows UPDATE e WITH { x: 1 } IN knows")
        .unwrap();
    let write = |ends: &str| {
        format!(
            "FOR d IN n LET found = (FOR v IN 1..5 OUTBOUND {ends} knows RETURN v._id) \
             UPDATE d WITH {{ found: found }} IN n"
        )
    };
    parse_and_plan(&write("@a TO @b")).unwrap();
    for (ends, end) in [
        ("@a TO d.b", "a traversal target that reads a variable is"),
        ("d.a TO @b", "correlated traversal starts are"),
        ("d.a TO d.b", "correlated traversal starts are"),
        ("@a TO DOCUMENT(d.b).ref", "DOCUMENT() is"),
        ("@a TO DOCUMENT(\"n/b\").ref", "DOCUMENT() is"),
    ] {
        let refused = refusal(&write(ends));
        let words = format!("{end} not supported in mutation queries");
        assert!(refused.contains(&words), "{ends}: {refused}");
    }
}

#[test]
fn a_misplaced_target_is_explained() {
    let refused = |query: &str| -> ParseError { parse_query(query).expect_err(query) };
    for (query, words) in [
        (
            "FOR v IN 1..5 OUTBOUND @a TO @b RETURN v",
            "unexpected `RETURN`",
        ),
        (
            "FOR v IN 1..5 OUTBOUND @a TO @b",
            "unexpected end of the query",
        ),
        (
            "FOR v IN 1..5 OUTBOUND @a TO @b TO @c knows RETURN v",
            "unexpected `@`",
        ),
        (
            "FOR v IN 1..5 OUTBOUND TO @b knows RETURN v",
            "unexpected `@`",
        ),
        (
            "FOR v IN 1..5 OUTBOUND @a knows TO @b RETURN v",
            "unexpected `TO`",
        ),
    ] {
        let message = refused(query).message;
        assert!(message.starts_with(words), "{query}: {message}");
    }
    // What may follow a start names the word.
    let message = refused("FOR v IN 1..5 OUTBOUND @a 5 RETURN v").message;
    assert!(message.contains("ANY or TO"), "{message}");
}

#[test]
fn the_plan_reads_both_ends() {
    // What only a target reads is not dropped as unread.
    let query = "FOR d IN n LET x = d.b FOR v IN 1..5 OUTBOUND d.a TO x knows RETURN 1";
    assert!(
        plan(query).to_string().contains("\"name\":\"x\""),
        "{}",
        plan(query)
    );
    // A subquery is correlated when only its target names an outer variable.
    for (ends, correlated) in [
        ("@a TO @b", false),
        ("@a TO d.b", true),
        ("d.a TO @b", true),
    ] {
        let query = format!(
            "FOR d IN n LET found = (FOR v IN 1..5 OUTBOUND {ends} knows RETURN v) RETURN found"
        );
        let text = plan(&query).to_string();
        assert!(
            text.contains(&format!("\"correlated\":{correlated}")),
            "{ends}: {text}"
        );
    }
    let query =
        parse_query("FOR v IN 1..5 OUTBOUND @a TO @b knows OPTIONS { prefer: @how } RETURN v");
    assert_eq!(query.unwrap().bind_vars, ["a", "b", "how"]);
    // As a value, a plan is what it was before there were targets.
    let plain = &traversals(&plan("FOR v IN 1..5 OUTBOUND @a knows RETURN v"))[0];
    assert!(plain.get("target").is_none(), "{plain}");
    let kept = serde_json::from_value::<PlanSource>(json!({"Traversal": plain}));
    assert!(matches!(kept, Ok(PlanSource::Traversal { .. })), "{kept:?}");
}

fn explained(query: &str) -> Value {
    let data = InMemoryDataset::new()
        .with_collection("n", vec![])
        .with_collection("knows", vec![]);
    let binds = ["a", "b", "u", "how"].map(|name| (name.to_string(), json!("steps")));
    let mut binds = HashMap::from(binds);
    binds.insert("n".into(), json!(2));
    let rows = parse_and_execute(query, &data, &binds).unwrap();
    let sites = rows[0]["sources"].as_array().unwrap();
    let found = sites.iter().find(|site| site["kind"] == "traversal");
    found.unwrap().clone()
}

#[test]
fn explain_shows_how_many_paths() {
    let shown = |to: &str, options: &str| {
        let query = format!("EXPLAIN FOR v IN 1..5 OUTBOUND @a {to} knows {options} RETURN v");
        explained(&query)["k"].clone()
    };
    assert_eq!(shown("TO @b", ""), 1);
    assert_eq!(shown("TO @b", "OPTIONS { k: 3 }"), 3);
    assert_eq!(shown("TO @b", "OPTIONS { k: @n }"), "@n");
    assert_eq!(shown("", ""), Value::Null);
}

#[test]
fn explain_shows_the_target() {
    for (ends, options, target, prefer, correlated) in [
        ("@a TO @b", "", json!("@b"), "steps", false),
        (
            "@a TO \"n/b\"",
            "OPTIONS { prefer: \"score\" }",
            json!("n/b"),
            "score",
            false,
        ),
        (
            "@a TO d.b",
            "OPTIONS { prefer: @how }",
            json!("d.b"),
            "@how",
            true,
        ),
        ("d.a TO @b", "", json!("@b"), "steps", true),
        (
            "@a TO CONCAT(\"n/\", \"b\")",
            "",
            json!("expression"),
            "steps",
            false,
        ),
        (
            "@a TO (FOR x IN n RETURN x._id)[0]",
            "",
            json!("expression"),
            "steps",
            true,
        ),
    ] {
        let site = explained(&format!(
            "EXPLAIN FOR d IN n FOR v, e IN 1..1 OUTBOUND {ends} knows {options} \
             FILTER e.confidence >= 0.5 RETURN v"
        ));
        assert_eq!(site["target"], target, "{ends}");
        assert_eq!(site["prefer"], prefer, "{ends}");
        assert_eq!(site["correlated"], correlated, "{ends}");
        // The filter takes no part in the search.
        assert_eq!(site["min_confidence_pushdown"], Value::Null, "{ends}");
        assert_eq!(site["unique_vertices"], Value::Null, "{ends}");
    }
    let site =
        explained("EXPLAIN FOR v, e IN 1..1 OUTBOUND @a knows FILTER e.confidence >= 0.5 RETURN v");
    assert_eq!(site["target"], Value::Null);
    assert_eq!(site["prefer"], Value::Null);
    assert_eq!(site["min_confidence_pushdown"], "0.5");
    assert_eq!(site["unique_vertices"], "path");
}
