//! A stored null has a name in Lua and stays distinct from a missing field.

use serde_json::json;

use crate::store::{Store, sample};

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_null_is_graph_null() {
    let store = Store::new().await;
    let result = store
        .answer(
            r#"local d = graph.get_document("docs", "s")
               return {
                 same = d.note == graph.null,
                 listed = d.mixed[1] == graph.null,
                 queried = graph.query("RETURN null")[1] == graph.null,
                 missing = d.nothing == graph.null,
                 missing_is_nil = d.nothing == nil,
                 is_nil = graph.null == nil,
                 text = tostring(d.note),
                 formatted = string.format("%s", graph.null),
                 other = d.list == graph.null,
               }"#,
        )
        .await;
    assert_eq!(
        result,
        json!({
            "same": true, "listed": true, "queried": true, "missing": false,
            "missing_is_nil": true, "is_nil": false, "text": "null",
            "formatted": "null", "other": false,
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn graph_null_is_written_bound_and_returned_as_null() {
    let store = Store::new().await;
    assert_eq!(store.answer("return graph.null").await, json!(null));
    assert_eq!(
        store
            .answer(
                r#"return graph.query("RETURN [@a, @b, TYPENAME(@a)]",
                                      { a = graph.null, b = { graph.null, 1, graph.null } })"#
            )
            .await,
        json!([[null, [null, 1, null], "null"]])
    );
    store
        .answer(
            r#"graph.create_document("copies", { _key = "n", note = graph.null, list = { graph.null } })
               graph.update_document("docs", "s", { list = graph.null })"#,
        )
        .await;
    assert_eq!(
        store.stored("copies", "n").await,
        json!({"note": null, "list": [null]})
    );
    let mut expected = sample();
    expected["list"] = json!(null);
    assert_eq!(store.stored("docs", "s").await, expected);
}

/// What the guide shows for testing a field and for giving a default.
#[tokio::test(flavor = "multi_thread")]
async fn a_default_covers_null_and_missing() {
    let store = Store::new().await;
    let result = store
        .answer(
            r#"local function default(value, fallback)
                   if value == nil or value == graph.null then return fallback end
                   return value
               end
               local d = graph.get_document("docs", "s")
               return { default(d.note, 0) + 1, default(d.nothing, 0) + 1, default(5, 0) + 1,
                        default(false, true) }"#,
        )
        .await;
    assert_eq!(result, json!([1, 1, 6, false]));
}

/// Every null shares one metatable, so a script must not get hold of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_script_cannot_change_what_null_is() {
    let store = Store::new().await;
    let result = store
        .answer(
            r#"return { getmetatable(graph.null) == false,
                        (pcall(setmetatable, graph.null, {})),
                        (pcall(function() return graph.null.x end)),
                        (pcall(function() return graph.null + 1 end)) }"#,
        )
        .await;
    assert_eq!(result, json!([true, false, false, false]));
}

#[tokio::test(flavor = "multi_thread")]
async fn null_as_a_limit_or_a_name_is_called_null() {
    let store = Store::new().await;
    let error = store
        .run(r#"return graph.find_documents("docs", { limit = graph.null })"#)
        .await
        .unwrap_err();
    assert!(error.contains("not a null"), "{error}");
    let error = store.run("return { [graph.null] = 1 }").await.unwrap_err();
    assert!(
        error.contains("null") && !error.contains("userdata"),
        "{error}"
    );
}
