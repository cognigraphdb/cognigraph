//! An empty table is a list, except where it is known to be an object.

use serde_json::json;

use crate::store::{Store, plain, sample};

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_table_is_a_list_wherever_it_goes() {
    let store = Store::new().await;
    for (script, expected) in [
        ("local r = {} return r", json!([])),
        (
            "return { items = {}, more = { {} } }",
            json!({"items": [], "more": [[]]}),
        ),
        (
            "local r = {} for _, x in ipairs({1, 2}) do if x > 5 then r[#r + 1] = x end end return r",
            json!([]),
        ),
        (
            r#"return graph.query("FOR x IN @ids RETURN x", { ids = {} })"#,
            json!([]),
        ),
        (
            r#"return graph.query("RETURN TYPENAME(@ids)", { ids = {} })"#,
            json!(["array"]),
        ),
        ("return graph.batch({})", json!([])),
    ] {
        assert_eq!(store.answer(script).await, expected, "{script}");
    }
    store
        .answer(r#"graph.create_document("copies", { _key = "e", tags = {} })"#)
        .await;
    assert_eq!(store.stored("copies", "e").await, json!({"tags": []}));
    // A stored list of which nothing is left.
    store
        .answer(
            r#"local d = graph.get_document("docs", "s")
               local left = {}
               for _, tag in ipairs(d.list) do if tag == "z" then left[#left + 1] = tag end end
               d.list = left
               while #d.mixed > 0 do table.remove(d.mixed) end
               graph.replace_document("docs", "s", d)"#,
        )
        .await;
    let doc = store.stored("docs", "s").await;
    assert_eq!((&doc["list"], &doc["mixed"]), (&json!([]), &json!([])));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_object_that_was_read_stays_one_on_every_way_back() {
    let store = Store::new().await;
    for write in [
        r#"graph.replace_document("docs", "s", d)"#,
        r#"graph.update_document("docs", "s", d)"#,
        r#"graph.batch({ { op = "replace", collection = "docs", key = "s", doc = d } })"#,
        r#"graph.batch({ { op = "update", collection = "docs", key = "s", merge = d } })"#,
    ] {
        store
            .answer(&format!(
                r#"local d = graph.get_document("docs", "s") {write}"#
            ))
            .await;
        assert_eq!(store.stored("docs", "s").await, sample(), "{write}");
    }
    for read in [
        r#"graph.get_document("docs", "s")"#,
        r#"graph.find_documents("docs")[1]"#,
        r#"graph.query("FOR d IN docs RETURN d")[1]"#,
        r#"graph.query("RETURN @d", { d = graph.get_document("docs", "s") })[1]"#,
    ] {
        let doc = store.answer(&format!("return {read}")).await;
        assert_eq!(plain(doc), sample(), "{read}");
    }
}

/// The table is the same object after the script has taken its fields out.
#[tokio::test(flavor = "multi_thread")]
async fn an_object_without_its_fields_is_still_an_object() {
    let store = Store::new().await;
    store
        .answer(
            r#"local d = graph.get_document("docs", "s")
               d.settings.color = nil
               for id in pairs(d.by_id) do d.by_id[id] = nil end
               graph.replace_document("docs", "s", d)"#,
        )
        .await;
    let doc = store.stored("docs", "s").await;
    assert_eq!((&doc["settings"], &doc["by_id"]), (&json!({}), &json!({})));
}

/// Versions before this rule stored a script's empty list as `{}`. What a
/// script puts into such a table decides, so its next append makes it a list.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_object_that_was_read_becomes_what_is_put_into_it() {
    let store = Store::new().await;
    store
        .answer(
            r#"local d = graph.get_document("docs", "s")
               table.insert(d.meta, "x")
               d.tags.color = "red"
               graph.replace_document("docs", "s", d)"#,
        )
        .await;
    let doc = store.stored("docs", "s").await;
    assert_eq!(doc["meta"], json!(["x"]));
    assert_eq!(doc["tags"], json!({"color": "red"}));
}

#[tokio::test(flavor = "multi_thread")]
async fn graph_object_makes_a_table_an_object() {
    let store = Store::new().await;
    for (script, expected) in [
        ("return graph.object()", json!({})),
        (
            "return { a = graph.object(), b = { graph.object() } }",
            json!({"a": {}, "b": [{}]}),
        ),
        (
            r#"local counts = graph.object() counts.x = 1 return counts"#,
            json!({"x": 1}),
        ),
        ("return graph.object({ x = 1 })", json!({"x": 1})),
        (
            "local t = {} return rawequal(graph.object(t), t)",
            json!(true),
        ),
        (
            r#"return graph.query("RETURN TYPENAME(@o)", { o = graph.object() })"#,
            json!(["object"]),
        ),
        // A list that was read, emptied and meant as an object from now on.
        (
            r#"return graph.object(graph.get_document("docs", "s").tags)"#,
            json!({}),
        ),
    ] {
        assert_eq!(store.answer(script).await, expected, "{script}");
    }
    store
        .answer(r#"graph.create_document("copies", { _key = "o", meta = graph.object() })"#)
        .await;
    assert_eq!(store.stored("copies", "o").await, json!({"meta": {}}));
}

/// Numbers as names would make a list or not, depending on which are used.
#[tokio::test(flavor = "multi_thread")]
async fn graph_object_takes_no_number_as_a_name() {
    let store = Store::new().await;
    for (script, place) in [
        ("return graph.object({ 1, 2 })", "`result[1]`"),
        (
            "local o = graph.object() o[7] = true return { o = o }",
            "`result.o[7]`",
        ),
        (
            "local o = graph.object({ a = 1 }) o[1] = 2 return o",
            "`result[1]`",
        ),
    ] {
        let error = store.run(script).await.unwrap_err();
        assert!(
            error.contains(place) && error.contains("tostring"),
            "{script}: {error}"
        );
    }
    for script in ["return graph.object(5)", r#"return graph.object("x")"#] {
        let error = store.run(script).await.unwrap_err();
        assert!(error.contains("graph.object"), "{script}: {error}");
    }
}

/// Where only an object can go, an empty table is one.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_document_merge_bind_table_or_edge_data_is_an_object() {
    let store = Store::new().await;
    let result = store
        .answer(
            r#"local id = graph.create_document("copies", {})
               graph.update_document("copies", id.key, {})
               graph.replace_document("copies", id.key, {})
               graph.batch({
                 { op = "insert", collection = "copies", doc = {} },
                 { op = "upsert", collection = "copies", doc = {} },
                 { op = "update", collection = "copies", key = id.key, merge = {} },
                 { op = "replace", collection = "copies", key = id.key, doc = {} },
               })
               graph.upsert_edge("docs/a", "docs/b", "knows", {}, { edge_collection = "links" })
               return { rows = graph.query("RETURN 1", {}), key = id.key }"#,
        )
        .await;
    assert_eq!(result["rows"], json!([1]));
    let key = result["key"].as_str().unwrap();
    assert_eq!(store.stored("copies", key).await, json!({}));
}

/// The exception is for the document itself: a field of it is a value.
#[tokio::test(flavor = "multi_thread")]
async fn a_field_named_like_a_document_is_an_ordinary_field() {
    let store = Store::new().await;
    store
        .answer(
            r#"graph.batch({ { op = "insert", collection = "copies",
                               doc = { _key = "f", doc = {}, merge = {} } } })
               graph.create_document("copies", { _key = "g", doc = {}, merge = {} })"#,
        )
        .await;
    for key in ["f", "g"] {
        let doc = store.stored("copies", key).await;
        assert_eq!(doc, json!({"doc": [], "merge": []}), "{key}");
    }
}
