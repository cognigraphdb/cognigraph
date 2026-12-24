//! `TEXT_SEARCH(collection, query, fields)` as a `FOR` source: what it
//! accepts, what it refuses and says, and what the in-memory engine returns.
//! `text_search_source.rs` in the Native crate holds both engines to the same
//! hits.

use std::collections::HashMap;

use cognigraph_query::{
    Expr, ForClause, InMemoryDataset, PlanSource, parse_and_execute, parse_and_plan, parse_query,
};
use serde_json::{Value, json};

fn data() -> InMemoryDataset {
    let doc = |key: &str, title: &str, body: Value| {
        json!({"_key": key, "_id": format!("docs/{key}"), "title": title, "body": body,
               "lang": if key < "c" { "en" } else { "de" }})
    };
    InMemoryDataset::new()
        .with_collection(
            "docs",
            vec![
                doc("d", "graph", json!("graph graph graph")),
                doc("a", "Graph databases", json!("A graph of facts.")),
                doc("b", "Cooking", json!("pasta, water and salt")),
                doc("f", "Twin", json!("the graph")),
                doc("e", "Numbers", json!(42)),
                doc("c", "Notes", json!("the graph")),
            ],
        )
        .with_collection("none", vec![])
        .with_collection("text_search", vec![json!({"_key": "t"})])
}

fn try_run(query: &str, binds: Value) -> Result<Vec<Value>, String> {
    let binds: HashMap<String, Value> = binds.as_object().unwrap().clone().into_iter().collect();
    parse_and_execute(query, &data(), &binds).map_err(|e| e.to_string())
}

fn run(query: &str) -> Vec<Value> {
    try_run(query, json!({})).unwrap_or_else(|e| panic!("{query}: {e}"))
}

fn refusal(query: &str) -> String {
    match parse_and_plan(query) {
        Ok(_) => panic!("{query} was accepted"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn the_source_is_a_collection_a_query_and_fields() {
    let fields = || Expr::Array(vec![Expr::String("title".into())]);
    for (query, collection, text, wanted) in [
        (
            r#"FOR d IN TEXT_SEARCH(docs, "a b", ["title"]) RETURN d"#,
            "docs",
            Expr::String("a b".into()),
            fields(),
        ),
        (
            r#"for d in text_search(`my-docs`, @q, ["title"]) return d"#,
            "my-docs",
            Expr::BindVar("q".into()),
            fields(),
        ),
        (
            "FOR d IN TEXT_SEARCH(docs, @q, @fields) RETURN d",
            "docs",
            Expr::BindVar("q".into()),
            Expr::BindVar("fields".into()),
        ),
    ] {
        let parsed = parse_query(query).unwrap();
        assert_eq!(
            parsed.for_clause(),
            Some(ForClause::TextSearch {
                var: "d".into(),
                collection: collection.into(),
                query: text.clone(),
                fields: wanted.clone(),
                options: Vec::new(),
            }),
            "{query}"
        );
        let plan = parse_and_plan(query).unwrap();
        assert_eq!(
            plan.first_source(),
            Some(PlanSource::TextSearch {
                collection: collection.into(),
                query: text,
                fields: wanted,
                options: Vec::new(),
            }),
            "{query}"
        );
    }
    let query = parse_query("FOR d IN TEXT_SEARCH(docs, @q, @fields) RETURN d").unwrap();
    assert_eq!(query.bind_vars, ["fields", "q"]);
}

#[test]
fn a_wrong_shape_is_refused_with_the_right_one() {
    for query in [
        r#"FOR d IN TEXT_SEARCH(docs, "x") RETURN d"#,
        r#"FOR d IN TEXT_SEARCH(docs, "x", ["title"], 5) RETURN d"#,
        r#"FOR d IN TEXT_SEARCH() RETURN d"#,
        r#"FOR d IN TEXT_SEARCH("docs", "x", ["title"]) RETURN d"#,
        r#"FOR d IN docs FILTER TEXT_SEARCH(d.title, "x") RETURN d"#,
        r#"RETURN text_search(docs, "x", ["title"])"#,
    ] {
        let message = refusal(query);
        assert!(
            message.contains("FOR d IN TEXT_SEARCH(collection, query, [\"field\"])"),
            "{query}: {message}"
        );
    }
}

#[test]
fn the_query_and_the_fields_are_known_before_the_run() {
    for query in [
        r#"FOR d IN TEXT_SEARCH(docs, 5, ["title"]) RETURN d"#,
        r#"FOR d IN TEXT_SEARCH(docs, d.title, ["title"]) RETURN d"#,
        r#"FOR d IN TEXT_SEARCH(docs, CONCAT("a", "b"), ["title"]) RETURN d"#,
        r#"FOR d IN TEXT_SEARCH(docs, "x", "title") RETURN d"#,
        r#"FOR d IN TEXT_SEARCH(docs, "x", ["title", 5]) RETURN d"#,
        r#"FOR d IN TEXT_SEARCH(docs, "x", [@field]) RETURN d"#,
        r#"FOR d IN TEXT_SEARCH(docs, "x", []) RETURN d"#,
    ] {
        let message = refusal(query);
        assert!(
            message.contains("a string or a bind variable")
                && message.contains("a nonempty array of field names"),
            "{query}: {message}"
        );
    }
    for binds in [
        json!({"q": 5, "f": ["title"]}),
        json!({"q": null, "f": ["title"]}),
        json!({"q": "x", "f": "title"}),
        json!({"q": "x", "f": ["title", 5]}),
        json!({"q": "x", "f": []}),
    ] {
        let message =
            try_run("FOR d IN TEXT_SEARCH(docs, @q, @f) RETURN d", binds.clone()).unwrap_err();
        assert!(
            message.contains("a nonempty array of field names"),
            "{binds}: {message}"
        );
    }
}

#[test]
fn it_is_the_first_for_of_the_outermost_query() {
    let source = r#"d IN TEXT_SEARCH(docs, "x", ["title"])"#;
    for query in [
        format!("FOR a IN docs FOR {source} RETURN d"),
        format!("LET a = 1 FOR {source} RETURN d"),
        format!("LET hits = (FOR {source} RETURN d) RETURN hits"),
        format!("FOR a IN docs RETURN LENGTH((FOR {source} RETURN 1))"),
        format!("FOR v IN VECTOR_SEARCH(docs, [1]) FOR {source} RETURN d"),
    ] {
        assert!(
            refusal(&query).contains("TEXT_SEARCH is only allowed as the first FOR"),
            "{query}: {}",
            refusal(&query)
        );
    }
    let vector = "LET a = 1 FOR d IN VECTOR_SEARCH(docs, [1]) RETURN d";
    assert!(refusal(vector).contains("VECTOR_SEARCH is only allowed as the first FOR"));
}

#[test]
fn the_name_stays_free_for_variables_and_collections() {
    assert_eq!(run("FOR d IN text_search RETURN d._key"), [json!("t")]);
    assert_eq!(run("LET text_search = 3 RETURN text_search"), [json!(3)]);
}

#[test]
fn hits_come_best_first_with_their_score() {
    let rows = run(r#"FOR d IN TEXT_SEARCH(docs, "GRAPH", ["body"]) RETURN [d._key, d._score]"#);
    let keys: Vec<&str> = rows.iter().map(|r| r[0].as_str().unwrap()).collect();
    // Three occurrences beat one; a shorter text beats a longer one; `c` and
    // `f` are equal and come in key order.
    assert_eq!(keys, ["d", "c", "f", "a"]);
    let scores: Vec<f64> = rows.iter().map(|r| r[1].as_f64().unwrap()).collect();
    assert!(scores.windows(2).all(|w| w[0] >= w[1]) && scores[3] > 0.0);
    assert_eq!(scores[1], scores[2]);
}

#[test]
fn any_term_in_any_field_matches() {
    let keys = |query: &str| {
        let mut keys: Vec<String> = run(query)
            .iter()
            .map(|k| k.as_str().unwrap().to_string())
            .collect();
        keys.sort();
        keys.join("")
    };
    assert_eq!(
        keys(r#"FOR d IN TEXT_SEARCH(docs, "graph", ["title"]) RETURN d._key"#),
        "ad"
    );
    assert_eq!(
        keys(r#"FOR d IN TEXT_SEARCH(docs, "graph salt", ["title", "body"]) RETURN d._key"#),
        "abcdf"
    );
    // A value that is not a string and a field nobody has hold no text.
    assert_eq!(
        keys(r#"FOR d IN TEXT_SEARCH(docs, "42", ["body"]) RETURN d._key"#),
        ""
    );
    assert_eq!(
        keys(r#"FOR d IN TEXT_SEARCH(docs, "graph", ["nope"]) RETURN d._key"#),
        ""
    );
}

#[test]
fn a_query_without_a_word_and_an_empty_collection_have_no_hits() {
    for source in [
        r#"TEXT_SEARCH(docs, "", ["title"])"#,
        r#"TEXT_SEARCH(docs, " ... ", ["title"])"#,
        r#"TEXT_SEARCH(none, "graph", ["title"])"#,
    ] {
        assert_eq!(
            run(&format!("FOR d IN {source} RETURN d")),
            Vec::<Value>::new(),
            "{source}"
        );
    }
    let count =
        r#"FOR d IN TEXT_SEARCH(docs, "zebra", ["title"]) COLLECT WITH COUNT INTO n RETURN n"#;
    assert_eq!(run(count), [json!(0)]);
}

#[test]
fn an_unknown_collection_and_a_reserved_field_are_errors() {
    let message = try_run(
        r#"FOR d IN TEXT_SEARCH(nope, "x", ["title"]) RETURN d"#,
        json!({}),
    );
    assert!(message.unwrap_err().contains("collection `nope` not found"));
    for fields in [
        r#"["_key"]"#,
        r#"["title", "title"]"#,
        r#"["-x"]"#,
        r#"[""]"#,
    ] {
        let query = format!(r#"FOR d IN TEXT_SEARCH(docs, "x", {fields}) RETURN d"#);
        let message = try_run(&query, json!({})).unwrap_err();
        assert!(message.contains("text search field"), "{fields}: {message}");
    }
}

#[test]
fn the_rest_of_the_language_works_on_the_hits() {
    let hits = r#"FOR d IN TEXT_SEARCH(docs, "graph", ["title", "body"])"#;
    assert_eq!(
        run(&format!("{hits} FILTER d.lang == \"en\" RETURN d._key")),
        [json!("a")]
    );
    assert_eq!(
        run(&format!(
            "{hits} COLLECT lang = d.lang WITH COUNT INTO n SORT lang RETURN [lang, n]"
        )),
        [json!(["de", 3]), json!(["en", 1])]
    );
    assert_eq!(
        run(&format!(
            "{hits} FOR o IN docs FILTER o.lang == d.lang AND o._key == \"b\" RETURN [d._key, o._key]"
        )),
        [json!(["a", "b"])]
    );
    assert_eq!(run(&format!("{hits} LIMIT 1, 2 RETURN d._key")).len(), 2);
}

#[test]
fn explain_names_the_source_its_fields_and_how_many_hits_it_reads() {
    let explain = |rest: &str| {
        let query = format!(r#"EXPLAIN FOR d IN TEXT_SEARCH(docs, "x", ["title", "body"]) {rest}"#);
        run(&query).remove(0)["sources"][0].clone()
    };
    assert_eq!(
        explain("LIMIT 7 RETURN d"),
        json!({"kind": "text_search", "collection": "docs", "var": "d", "depth": 0,
               "fields": ["title", "body"], "limit_pushdown": 7, "top_k": 7})
    );
    let bound = "EXPLAIN FOR d IN TEXT_SEARCH(docs, @q, @f) LIMIT @n RETURN d";
    let bound = try_run(bound, json!({"q": "x", "f": ["title"], "n": 7})).unwrap();
    assert_eq!(bound[0]["sources"][0]["fields"], json!("@f"));
    for (rest, top_k) in [
        ("RETURN d", 100),
        ("FILTER d.lang == \"en\" LIMIT 7 RETURN d", 100),
        ("SORT d.title LIMIT 150 RETURN d", 150),
        ("COLLECT WITH COUNT INTO n RETURN n", 100),
    ] {
        let source = explain(rest);
        assert_eq!(source["top_k"], json!(top_k), "{rest}");
        assert_eq!(source["limit_pushdown"], Value::Null, "{rest}");
    }
}
