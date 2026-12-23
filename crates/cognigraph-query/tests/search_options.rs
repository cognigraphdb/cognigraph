//! `OPTIONS { k, model, filter }` on `VECTOR_SEARCH` and `OPTIONS { k }` on
//! `TEXT_SEARCH`: what they accept, what they refuse and say, and what the
//! in-memory engine returns. `search_options.rs` in the Native crate holds
//! the store to the same rows.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_and_plan};
use serde_json::{Value, json};

/// 300 documents, further from `[1, 0]` with each number. The last ten are
/// German; every third has the model `m3`, the others `m1`.
fn data() -> InMemoryDataset {
    let docs = (0..300).map(|i| {
        let angle = f64::from(i) / 300.0;
        json!({"_key": format!("d{i:03}"), "_id": format!("docs/d{i:03}"), "n": i,
            "lang": if i >= 290 { "de" } else { "en" },
            "model_name": if i % 3 == 0 { "m3" } else { "m1" },
            "source": {"system": if i % 2 == 0 { "mail" } else { "wiki" }},
            "text": format!("{} word{}", "tea ".repeat(1 + i as usize % 5), i % 7),
            "embedding": [angle.cos(), angle.sin()]})
    });
    InMemoryDataset::new().with_collection("docs", docs.collect())
}

fn try_run(query: &str, binds: Value) -> Result<Vec<Value>, String> {
    let binds: HashMap<String, Value> = binds.as_object().unwrap().clone().into_iter().collect();
    parse_and_execute(query, &data(), &binds).map_err(|e| e.to_string())
}

fn run(query: &str) -> Vec<Value> {
    try_run(query, json!({})).unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// The numbers of the documents a search with these options returns.
fn near(options: &str, rest: &str) -> Vec<i64> {
    let query = format!("FOR d IN VECTOR_SEARCH(docs, [1, 0]) {options} {rest} RETURN d.n");
    let rows = run(&query);
    rows.iter().map(|row| row.as_i64().unwrap()).collect()
}

fn refusal(query: &str) -> String {
    match parse_and_plan(query) {
        Ok(_) => panic!("{query} was accepted"),
        Err(e) => e.to_string(),
    }
}

fn numbers(range: std::ops::Range<i64>) -> Vec<i64> {
    range.collect()
}

#[test]
fn k_says_how_many_hits_are_read_and_limit_how_many_rows_are_returned() {
    let german = r#"FILTER d.lang == "de""#;
    // Without it the hundred nearest are read, and none of them is German.
    assert_eq!(near("", &format!("{german} LIMIT 5")), numbers(0..0));
    assert_eq!(
        near("OPTIONS { k: 300 }", &format!("{german} LIMIT 5")),
        numbers(290..295)
    );
    assert_eq!(near("OPTIONS { k: 295 }", german), numbers(290..295));
    // K stands whatever follows, below the default and below LIMIT too.
    assert_eq!(near("OPTIONS { k: 4 }", ""), numbers(0..4));
    assert_eq!(near("OPTIONS { k: 4 }", "LIMIT 10"), numbers(0..4));
    assert_eq!(near("OPTIONS { k: 4 }", "LIMIT 2"), numbers(0..2));
    assert_eq!(near("OPTIONS { k: 4 }", "LIMIT 3, 10"), numbers(3..4));
    assert_eq!(near("OPTIONS { k: 4 }", "SORT d.n DESC LIMIT 2"), [3, 2]);
    assert_eq!(
        run("FOR d IN VECTOR_SEARCH(docs, [1, 0]) OPTIONS { k: 250 }
             COLLECT WITH COUNT INTO hits RETURN hits"),
        [json!(250)]
    );
    // An empty object asks for nothing, and more than there are is all.
    assert_eq!(near("OPTIONS {}", ""), numbers(0..100));
    assert_eq!(near("OPTIONS { k: 10000 }", ""), numbers(0..300));
    // A threshold after it filters those hits.
    let threshold = (2.5f64 / 300.0).cos();
    assert_eq!(
        near(
            "OPTIONS { k: 10 }",
            &format!("FILTER d._score >= {threshold}")
        ),
        numbers(0..3)
    );
}

#[test]
fn a_model_is_chosen_before_the_nearest_are() {
    let third = |to: i64| (0..to).map(|i| i * 3).collect::<Vec<_>>();
    assert_eq!(near(r#"OPTIONS { k: 5, model: "m3" }"#, ""), third(5));
    // The default K and a LIMIT count hits of that model.
    assert_eq!(near(r#"OPTIONS { model: "m3" }"#, ""), third(100));
    assert_eq!(near(r#"OPTIONS { model: "m3" }"#, "LIMIT 7"), third(7));
    // The filter after the search sees the nearest five of any model.
    assert_eq!(
        near("OPTIONS { k: 5 }", r#"FILTER d.model_name == "m3""#),
        [0, 3]
    );
    assert_eq!(near(r#"OPTIONS { model: "M3" }"#, ""), numbers(0..0));
    assert_eq!(near(r#"OPTIONS { model: "" }"#, ""), numbers(0..0));
}

#[test]
fn a_filter_in_the_options_holds_before_the_nearest_are_taken() {
    for (filter, wanted) in [
        (r#"d.lang == "de""#, numbers(290..293)),
        (r#""de" == d.lang"#, numbers(290..293)),
        (r#"d.lang != "en""#, numbers(290..293)),
        (r#"d.lang IN ["de", "at"] AND d.n > 291"#, numbers(292..295)),
        ("d.n >= 120 AND 125 > d.n", numbers(120..123)),
        (
            r#"d.source.system == "wiki" AND d.n > 200"#,
            vec![201, 203, 205],
        ),
        // A field no document has is null, as in FILTER.
        ("d.none == null", numbers(0..3)),
        ("d.none != null", numbers(0..0)),
        // `n` is a number, so it never orders against a string.
        (r#"d.n < "5""#, numbers(0..0)),
        (r#"(d.lang == "de")"#, numbers(290..293)),
        // A negative number and a list are constants too.
        ("d.n > -1", numbers(0..3)),
        ("-5.5 >= d.n", numbers(0..0)),
        ("d.n IN [-1, 7, 8]", numbers(7..9)),
        (r#"d.source == ["mail"]"#, numbers(0..0)),
        // Equalities on one field are the list they make.
        (
            r#"d.lang == "at" OR "de" == d.lang OR d.lang IN ["fr"]"#,
            numbers(290..293),
        ),
        (
            r#"(d.n == 7 OR d.n == 300) AND d.lang == "en""#,
            numbers(7..8),
        ),
    ] {
        assert_eq!(
            near(&format!("OPTIONS {{ k: 3, filter: {filter} }}"), ""),
            wanted,
            "{filter}"
        );
    }
    // Without `k` the rule for LIMIT counts what passes.
    assert_eq!(
        near(r#"OPTIONS { filter: d.lang == "de" }"#, "LIMIT 2"),
        numbers(290..292)
    );
    assert_eq!(
        near(r#"OPTIONS { filter: d.lang == "de" }"#, ""),
        numbers(290..300)
    );
    // With a model both hold.
    assert_eq!(
        near(
            r#"OPTIONS { filter: d.lang == "de", model: "m3", k: 3 }"#,
            ""
        ),
        [291, 294, 297]
    );
}

#[test]
fn a_text_search_takes_k() {
    let query =
        |rest: &str| format!(r#"FOR d IN TEXT_SEARCH(docs, "tea", ["text"]) {rest} RETURN d._key"#);
    let all = run(&query("OPTIONS { k: 10000 }"));
    assert_eq!(all.len(), 300);
    assert_eq!(run(&query("")), all[..100]);
    assert_eq!(run(&query("OPTIONS { k: 3 }")), all[..3]);
    assert_eq!(
        run(&query("options { k: 150 } LIMIT 120, 10")),
        all[120..130]
    );
    let german = run(&query(r#"OPTIONS { k: 300 } FILTER d.lang == "de""#));
    assert_eq!(german.len(), 10);
    assert_eq!(
        try_run(&query("OPTIONS { k: @k }"), json!({"k": 7})).unwrap(),
        all[..7]
    );
}

#[test]
fn options_can_be_bound() {
    let query = "FOR d IN VECTOR_SEARCH(docs, @v)
        OPTIONS { k: @k, model: @model, filter: d.lang == @lang AND d.n IN @n }
        RETURN d.n";
    let binds =
        json!({"v": [1, 0], "k": 2, "model": "m3", "lang": "de", "n": [299, 297, 294, 290]});
    let plan = parse_and_plan(query).unwrap();
    assert_eq!(plan.bind_vars, ["k", "lang", "model", "n", "v"]);
    assert_eq!(
        try_run(query, binds.clone()).unwrap(),
        [json!(294), json!(297)]
    );
    // In a list too, beside literals.
    let listed = "FOR d IN VECTOR_SEARCH(docs, [1, 0])
        OPTIONS { filter: d.n IN [@n, 5, [@n]] } RETURN d.n";
    assert_eq!(
        try_run(listed, json!({"n": 3})).unwrap(),
        [json!(3), json!(5)]
    );
    let refused = try_run(listed, json!({})).unwrap_err();
    assert!(refused.contains("n"), "{refused}");
    // One that is missing is named.
    for name in ["k", "model", "lang", "n"] {
        let mut binds = binds.clone();
        binds.as_object_mut().unwrap().remove(name);
        let refused = try_run(query, binds).unwrap_err();
        assert!(refused.contains(name), "{name}: {refused}");
    }
}

#[test]
fn a_bound_value_of_another_kind_is_refused() {
    let k = "VECTOR_SEARCH option `k` takes a whole number from 1 to 10000 or a bind variable";
    let model = "VECTOR_SEARCH option `model` takes a string or a bind variable";
    for (option, value, message) in [
        ("k", json!(0), k),
        ("k", json!(-1), k),
        ("k", json!(2.5), k),
        ("k", json!(10_001), k),
        ("k", json!("5"), k),
        ("k", json!(null), k),
        ("model", json!(null), model),
        ("model", json!(3), model),
    ] {
        let query =
            format!("FOR d IN VECTOR_SEARCH(docs, [1, 0]) OPTIONS {{ {option}: @value }} RETURN d");
        let refused = try_run(&query, json!({"value": value})).unwrap_err();
        assert!(refused.contains(message), "{option} {value}: {refused}");
    }
}

#[test]
fn what_an_option_cannot_be_is_refused_before_the_run() {
    let vector = |options: &str| {
        refusal(&format!(
            "FOR d IN VECTOR_SEARCH(docs, @v) OPTIONS {options} RETURN d"
        ))
    };
    let text = |options: &str| {
        refusal(&format!(
            r#"FOR d IN TEXT_SEARCH(docs, "tea", ["text"]) OPTIONS {options} RETURN d"#
        ))
    };
    let filter = "VECTOR_SEARCH option `filter` compares fields of `d` with constants, \
                  joined by AND: `d.lang == \"en\" AND d.year >= @year`";
    for (refused, message) in [
        (
            vector("{ k: 0 }"),
            "option `k` takes a whole number from 1 to 10000",
        ),
        (vector("{ k: 10001 }"), "option `k` takes a whole number"),
        (vector("{ k: 2.5 }"), "option `k` takes a whole number"),
        (vector("{ k: 1 + 1 }"), "option `k` takes a whole number"),
        (vector("{ k: null }"), "option `k` takes a whole number"),
        (vector("{ k: d.n }"), "option `k` takes a whole number"),
        (vector("{ model: 1 }"), "option `model` takes a string"),
        (vector("{ model: null }"), "option `model` takes a string"),
        (vector("{ k: 1, k: 2 }"), "`k` is declared more than once"),
        (
            vector("{ limit: 5 }"),
            "unknown VECTOR_SEARCH option `limit`; the options are `k`, `model` and `filter`",
        ),
        (vector("{ K: 5 }"), "unknown VECTOR_SEARCH option `K`"),
        (
            text(r#"{ model: "m" }"#),
            "unknown TEXT_SEARCH option `model`; the only option is `k`",
        ),
        (
            text(r#"{ filter: d.lang == "de" }"#),
            "unknown TEXT_SEARCH option `filter`; the only option is `k`",
        ),
        (
            text(r#"{ k: "5" }"#),
            "TEXT_SEARCH option `k` takes a whole number",
        ),
        // What the store cannot decide by itself is not run after the cut
        // without a word.
        (vector(r#"{ filter: LOWER(d.lang) == "de" }"#), filter),
        (vector(r#"{ filter: d.lang == "de" OR d.n == 1 }"#), filter),
        (
            vector(r#"{ filter: d.lang == "de" OR d.lang > "x" }"#),
            filter,
        ),
        (vector(r#"{ filter: NOT d.lang == "de" }"#), filter),
        (vector(r#"{ filter: d.n == 1 AND d.n == d.m }"#), filter),
        (vector(r#"{ filter: d == "de" }"#), filter),
        (vector("{ filter: d.old }"), filter),
        (vector(r#"{ filter: d.lang IN "de" }"#), filter),
        (vector("{ filter: d.n == -d.m }"), filter),
        (vector("{ filter: d.n IN [1, d.m] }"), filter),
        (vector(r#"{ filter: "de" IN d.langs }"#), filter),
        (vector("{ filter: null }"), filter),
        (vector("{ k: [5] }"), "option `k` takes a whole number"),
        (vector("{ k: [@k] }"), "option `k` takes a whole number"),
        (vector("{ k: -5 }"), "option `k` takes a whole number"),
        (vector("{ k }"), "option `k` takes a whole number"),
        (
            vector(r#"{ "filter": d.lang == "de", filter: d.n == 1 }"#),
            "declared more than once",
        ),
        (vector("{ filter: @filter }"), filter),
        (vector("{ filter: true }"), filter),
        (vector(r#"{ filter: { lang: "de" } }"#), filter),
        (vector(r#"{ filter: e.lang == "de" }"#), filter),
        (
            vector("{ filter: d.lang IN (FOR x IN langs RETURN x._key) }"),
            filter,
        ),
        // The score is there only after the search.
        (
            vector("{ filter: d._score >= 0.5 }"),
            "`_score` is not known before the search; write `FILTER d._score >= …` after it",
        ),
    ] {
        assert!(refused.contains(message), "{refused}\n  wanted: {message}");
    }
}

#[test]
fn options_stand_after_a_search_or_a_traversal_only() {
    for source in ["docs", "[1, 2]", "FLATTEN(docs)", "UNIQUE([1])"] {
        let refused = refusal(&format!("FOR d IN {source} OPTIONS {{ k: 5 }} RETURN d"));
        assert!(
            refused.contains(
                "OPTIONS stands after VECTOR_SEARCH, TEXT_SEARCH or a traversal, not after another source"
            ),
            "{refused}"
        );
    }
    // The word stays free for a collection, a variable and a field.
    let data = InMemoryDataset::new()
        .with_collection("options", vec![json!({"_key": "o", "_id": "options/o"})]);
    let query = "FOR options IN options LET k = options._key RETURN { options: k }";
    assert_eq!(
        parse_and_execute(query, &data, &HashMap::new()).unwrap(),
        [json!({"options": "o"})]
    );
}

#[test]
fn a_wrong_number_of_arguments_is_named() {
    for (call, message) in [
        (
            "VECTOR_SEARCH(docs, @v, { k: 5 })",
            "VECTOR_SEARCH takes 2 arguments, got 3; it is written `FOR d IN VECTOR_SEARCH(collection, vector)`, with `OPTIONS { … }` after it",
        ),
        (
            "VECTOR_SEARCH(docs)",
            "VECTOR_SEARCH takes 2 arguments, got 1",
        ),
        ("VECTOR_SEARCH()", "VECTOR_SEARCH takes 2 arguments, got 0"),
        (
            r#"TEXT_SEARCH(docs, "tea")"#,
            "TEXT_SEARCH takes 3 arguments, got 2; it is written `FOR d IN TEXT_SEARCH(collection, query, [\"field\"])`",
        ),
        (
            r#"text_search(docs, "tea", ["text"], 5)"#,
            "TEXT_SEARCH takes 3 arguments, got 4",
        ),
    ] {
        for options in ["", "OPTIONS { k: 5 }"] {
            let refused = refusal(&format!("FOR d IN {call} {options} RETURN d"));
            assert!(refused.contains(message), "{refused}\n  wanted: {message}");
        }
    }
}

#[test]
fn a_misspelt_options_is_recognised() {
    let refused = refusal("FOR d IN VECTOR_SEARCH(docs, @v) OPTION { k: 5 } RETURN d");
    assert!(refused.contains("did you mean `OPTIONS`?"), "{refused}");
}

#[test]
fn explain_shows_the_options() {
    let source = |query: &str, binds: Value| {
        let plan = try_run(&format!("EXPLAIN {query}"), binds).unwrap();
        plan[0]["sources"][0].clone()
    };
    let shown = source(
        r#"FOR d IN VECTOR_SEARCH(docs, [1, 0])
           OPTIONS { k: 300, model: "m3", filter: d.lang == "de" AND d.n >= @n } LIMIT 5 RETURN d"#,
        json!({"n": 1}),
    );
    assert_eq!(shown["top_k"], 300);
    assert_eq!(shown["limit_pushdown"], json!(null));
    assert_eq!(shown["model"], "m3");
    assert_eq!(shown["filter"], json!([".lang == \"de\"", ".n >= @n"]));
    let lists = source(
        r#"FOR d IN VECTOR_SEARCH(docs, [1, 0])
           OPTIONS { filter: d.n IN [@n, -1, "x"] AND d.`a.b` != null } RETURN d"#,
        json!({"n": 1}),
    );
    assert_eq!(
        lists["filter"],
        json!([".n IN [@n,-1,\"x\"]", ".`a.b` != null"])
    );
    let bound = source(
        "FOR d IN VECTOR_SEARCH(docs, [1, 0]) OPTIONS { k: @k, model: @m } RETURN d",
        json!({"k": 5, "m": "m1"}),
    );
    assert_eq!(
        (&bound["top_k"], &bound["model"]),
        (&json!("@k"), &json!("@m"))
    );
    let plain = source(
        "FOR d IN VECTOR_SEARCH(docs, [1, 0]) LIMIT 5 RETURN d",
        json!({}),
    );
    assert_eq!(plain["limit_pushdown"], 5);
    assert_eq!(
        (&plain["model"], &plain["filter"]),
        (&json!(null), &json!([]))
    );
    let text = source(
        r#"FOR d IN TEXT_SEARCH(docs, "tea", ["text"]) OPTIONS { k: 7 } LIMIT 5 RETURN d"#,
        json!({}),
    );
    assert_eq!(
        (&text["top_k"], &text["limit_pushdown"]),
        (&json!(7), &json!(null))
    );
}

/// The comparisons a filter option takes are the ones a scan hands to the
/// store, so a constant means the same in both.
#[test]
fn a_scan_pushes_the_same_comparisons() {
    let query = |rest: &str| {
        format!(r#"{rest} FOR d IN docs FILTER d.n > -1 AND d.n IN [@n, 2, -3] LIMIT 9 RETURN d.n"#)
    };
    let plan = try_run(&query("EXPLAIN"), json!({"n": 1})).unwrap();
    let pushdown = &plan[0]["sources"][0]["pushdown"];
    assert_eq!(
        pushdown["predicates"],
        json!([".n > -1", ".n IN [@n,2,-3]"])
    );
    assert_eq!(pushdown["fetch_limit"], 9);
    assert_eq!(
        try_run(&query(""), json!({"n": 1})).unwrap(),
        [json!(1), json!(2)]
    );
}
