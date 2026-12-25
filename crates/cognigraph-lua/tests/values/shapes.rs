//! A table JSON cannot hold as it is, and a number or text it cannot hold, are
//! refused in every place a value leaves the script, and nothing is written.

use serde_json::json;

use crate::store::Store;

/// A Lua value, where in it the fault is, and what the message must say.
const REFUSED: &[(&str, &str, &str)] = &[
    (r#"{ "a", "b", name = "x" }"#, ".name", "list"),
    (
        r#"{ list = { "a", extra = "lost" } }"#,
        ".list.extra",
        "list",
    ),
    ("{ 1, nil, 3 }", "[2]", "graph.null"),
    (r#"{ [1] = "a", [5] = "e" }"#, "[2]", "graph.null"),
    (r#"{ [2024] = "x" }"#, "[1]", "tostring"),
    (r#"{ name = "x", [7] = "y" }"#, "[7]", "tostring"),
    (r#"{ [0] = "x" }"#, "[0]", "tostring"),
    (r#"{ "a", [0] = "x" }"#, "[0]", "tostring"),
    (r#"{ [-1] = "x" }"#, "[-1]", "tostring"),
    (r#"{ [1.5] = "x" }"#, "[1.5]", "tostring"),
    (
        r#"{ [graph.query("RETURN 9007199254740993")[1]] = "x" }"#,
        "[9007199254740993]",
        "tostring",
    ),
    (r#"{ [true] = "x" }"#, "[true]", "boolean"),
    ("{ 0 / 0 }", "[1]", "NaN"),
    ("{ score = 1 / 0 }", ".score", "infinite"),
    ("{ a = { b = { 1, -1 / 0 } } }", ".a.b[2]", "infinite"),
    ("{ f = function() end }", ".f", "function"),
    ("{ co = coroutine.create(function() end) }", ".co", "thread"),
    (r#"{ text = "caf\195" }"#, ".text", "UTF-8"),
    (r#"{ ["caf\195"] = 1 }"#, "", "UTF-8"),
    (
        r#"{ ["first name"] = { 1, x = 2 } }"#,
        r#"["first name"].x"#,
        "list",
    ),
    (
        "(function() local t = {} t.self = t return t end)()",
        ".self",
        "itself",
    ),
];

/// The places a value leaves a script: the script around it, what the binding
/// is called, and the name of the value in the message.
const PLACES: &[(&str, &str, &str)] = &[
    ("return VALUE", "", "result"),
    (
        r#"graph.create_document("copies", { _key = "n", field = VALUE })"#,
        "graph.create_document: ",
        "doc.field",
    ),
    (
        r#"graph.update_document("docs", "s", { field = VALUE })"#,
        "graph.update_document: ",
        "merge.field",
    ),
    (
        r#"graph.replace_document("docs", "s", { field = VALUE })"#,
        "graph.replace_document: ",
        "doc.field",
    ),
    (
        r#"graph.upsert_edge("docs/a", "docs/b", "knows", { field = VALUE }, { edge_collection = "links" })"#,
        "graph.upsert_edge: ",
        "data.field",
    ),
    (
        r#"graph.query("INSERT { _key: 'n', v: @v } INTO copies", { v = VALUE })"#,
        "graph.query: ",
        "bind_vars.v",
    ),
    (
        r#"graph.batch({ { op = "insert", collection = "copies", doc = { _key = "m" } },
                         { op = "insert", collection = "copies", doc = { v = VALUE } } })"#,
        "graph.batch: ",
        "ops[2].doc.v",
    ),
];

#[tokio::test(flavor = "multi_thread")]
async fn a_value_json_cannot_hold_is_refused_everywhere_with_its_place() {
    let store = Store::new().await;
    let before = store.snapshot().await;
    for (script, operation, name) in PLACES {
        for (value, place, reason) in REFUSED {
            let script = script.replace("VALUE", value);
            let error = store
                .run(&script)
                .await
                .expect_err(&format!("{script} was not refused"));
            let expected = format!("{operation}`{name}{place}`");
            assert!(
                error.starts_with(&expected) && error.contains(reason),
                "{script}\n  expected {expected} … {reason}\n  got      {error}"
            );
        }
        assert_eq!(store.snapshot().await, before, "{script} wrote something");
    }
}

/// The table itself is at fault, not something in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_is_no_table_is_refused_too() {
    let store = Store::new().await;
    for (script, reason) in [
        ("return 0 / 0", "NaN"),
        ("return function() end", "function"),
        (r#"return "\255""#, "UTF-8"),
        ("return coroutine.create(function() end)", "thread"),
    ] {
        let error = store.run(script).await.unwrap_err();
        assert!(
            error.starts_with("`result`") && error.contains(reason),
            "{script}: {error}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_list_to_which_a_script_adds_a_name_or_a_gap_is_refused() {
    let store = Store::new().await;
    let before = store.snapshot().await;
    for (change, place) in [
        (r#"d.list.color = "red""#, "`doc.list.color`"),
        ("d.list[2] = nil", "`doc.list[2]`"),
        (r#"d.list[9] = "z""#, "`doc.list[4]`"),
        ("d.settings[1] = 5", "`doc.settings[1]`"),
    ] {
        let script = format!(
            r#"local d = graph.get_document("docs", "s") {change}
               graph.replace_document("docs", "s", d)"#
        );
        let error = store.run(&script).await.unwrap_err();
        assert!(error.contains(place), "{change}: {error}");
        assert_eq!(store.snapshot().await, before, "{change}");
    }
}

/// How a list was filled does not matter, only that it has no gaps.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_is_a_list_however_it_was_built() {
    let store = Store::new().await;
    for (script, expected) in [
        (
            "local t = {} for i = 5, 1, -1 do t[i] = i end return t",
            json!([1, 2, 3, 4, 5]),
        ),
        (
            "local t = {} t[2] = 'b' t[1] = 'a' t[3] = 'c' return t",
            json!(["a", "b", "c"]),
        ),
        // Lua walks this one as 1 to 32, then 35, 34 and 33.
        (
            "local t, k = {}, 3 for _ = 1, 35 do t[k] = k k = (k + 16) % 35 + 1 end return t",
            json!((1..=35).collect::<Vec<_>>()),
        ),
        ("return { 1, 2, 3, nil }", json!([1, 2, 3])),
        (
            "local t = { 1, 2, 3 } t[#t] = nil t.x = 1 t.x = nil return t",
            json!([1, 2]),
        ),
        (
            "local t = { 3, 1, 2 } table.sort(t) table.insert(t, 1, 0) return t",
            json!([0, 1, 2, 3]),
        ),
        ("return { graph.null, 2 }", json!([null, 2])),
        // The same table twice is not a cycle.
        (
            "local a = { 1 } return { a, a, { a } }",
            json!([[1], [1], [[1]]]),
        ),
        (
            r#"return { ["1"] = "a", ["2"] = "b" }"#,
            json!({"1": "a", "2": "b"}),
        ),
    ] {
        assert_eq!(store.answer(script).await, expected, "{script}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_returns_one_value_or_none() {
    let store = Store::new().await;
    for script in [
        "return 1, 2, 3",
        "return nil, 'message'",
        "return 1, nil, 3",
        // gsub also gives how many it replaced.
        "return ('abc'):gsub('b', 'x')",
    ] {
        let error = store.run(script).await.unwrap_err();
        assert!(
            error.contains("one value") && error.contains("parentheses"),
            "{script}: {error}"
        );
    }
    for (script, expected) in [
        ("return", json!(null)),
        ("return nil", json!(null)),
        ("return 7, nil", json!(7)),
        ("return nil, nil", json!(null)),
        ("return false", json!(false)),
        ("return (('abc'):gsub('b', 'x'))", json!("axc")),
    ] {
        assert_eq!(store.answer(script).await, expected, "{script}");
    }
}

/// A search vector and a list of field names lost everything after a gap.
#[tokio::test(flavor = "multi_thread")]
async fn a_vector_and_a_list_of_fields_are_read_whole_or_refused() {
    let store = Store::new().await;
    for (script, place) in [
        (
            r#"return graph.similarity("docs", { 0.1, nil, 0.3 })"#,
            "graph.similarity: `vector[2]`",
        ),
        (
            r#"return graph.similarity("docs", { 0.1, 0 / 0 })"#,
            "graph.similarity: `vector[2]`",
        ),
        (
            r#"return graph.similarity("docs", { 0.1, graph.null })"#,
            "graph.similarity: `vector[2]` does not fit",
        ),
        (
            r#"return graph.similarity("docs", { 0.1, 0.2, "0.3" })"#,
            "graph.similarity: `vector[3]` does not fit",
        ),
        (
            r#"return graph.text_search("docs", "a", { fields = { "title", 5 } })"#,
            "graph.text_search: Validation error: `fields[2]` does not fit",
        ),
        (
            r#"return graph.similarity("docs", "text")"#,
            "graph.similarity: `vector` must be a list, not text",
        ),
        (
            r#"return graph.text_search("docs", "a", { fields = { "title", nil, "body" } })"#,
            "graph.text_search: Validation error: `fields[2]`",
        ),
        (
            r#"return graph.text_search("docs", "a", { fields = { "title", boost = 2 } })"#,
            "graph.text_search: Validation error: `fields.boost`",
        ),
        (
            r#"return graph.text_search("docs", "a", { fields = "title" })"#,
            "graph.text_search: Validation error: `fields` must be a list, not text",
        ),
        (
            r#"return graph.query("RETURN 1", { 1, 2 })"#,
            "graph.query: `bind_vars` must be an object, not a list",
        ),
        (
            r#"return graph.query("RETURN 1", "text")"#,
            "graph.query: `bind_vars` must be a table, not text",
        ),
        (
            r#"return graph.query("RETURN 1", graph.null)"#,
            "graph.query: `bind_vars` must be a table, not null",
        ),
        (
            r#"return graph.batch({ { op = "insert" } })"#,
            "graph.batch: `ops[1]` does not fit: missing field `collection`",
        ),
        (
            r#"return graph.batch({ { op = "delete", collection = "docs", key = "x" },
                                    { op = "delete", collection = "docs" } })"#,
            "graph.batch: `ops[2]` does not fit: missing field `key`",
        ),
        (
            r#"return graph.batch({ { op = "insert", collection = "docs", key = "x", doc = {} } })"#,
            "graph.batch: `ops[1]` does not fit: unknown field `key`",
        ),
        (
            r#"return graph.batch({ op = "delete", collection = "docs", key = "x" })"#,
            "graph.batch: `ops` must be a list",
        ),
    ] {
        let error = store.run(script).await.unwrap_err();
        assert!(error.starts_with(place), "{script}: {error}");
    }
    for script in [
        r#"return graph.text_search("docs", "a", { fields = { "note" }, limit = 5 })"#,
        r#"return graph.text_search("docs", "a", { limit = 5 })"#,
        r#"return graph.text_search("docs", "a")"#,
        r#"return graph.similarity("docs", { 1, 0.5 })"#,
    ] {
        assert_eq!(store.answer(script).await, json!([]), "{script}");
    }
}

/// A name of any length and content is shown in a form a person can read.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_or_odd_name_does_not_fill_the_message() {
    let store = Store::new().await;
    let error = store
        .run(r#"return { [("k"):rep(100000)] = { 1, x = 1 } }"#)
        .await
        .unwrap_err();
    assert!(error.len() < 500, "{} bytes", error.len());
    let error = store
        .run(r#"return { ["a\n\"b"] = { 1, x = 1 } }"#)
        .await
        .unwrap_err();
    assert!(error.contains(r#"`result["a\n\"b"].x`"#), "{error}");
}
