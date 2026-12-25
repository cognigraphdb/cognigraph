//! `graph.similarity` with a filter, against `VECTOR_SEARCH` with the same.

use serde_json::json;

use super::support::Host;
use super::support::stores::{Folder, stores};

#[tokio::test(flavor = "multi_thread")]
async fn a_filter_holds_before_the_nearest_are_taken() {
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        let host = Host::on(store);
        for n in 0..40_i32 {
            let mut doc = json!({
                "_key": format!("k{n:02}"), "embedding": [1.0, f64::from(n) / 40.0],
                "model_name": if n % 2 == 0 { "a" } else { "b" },
                "lang": if n % 4 < 2 { "de" } else { "en" },
                "at": {"year": 2000 + n},
            });
            if n % 5 == 0 {
                doc["at"] = json!(null);
            }
            host.store.create_document("docs", doc).await.unwrap();
        }
        for (options, cgql) in [
            ("{ filter = {} }", "{ k: 4 }"),
            (
                r#"{ filter = { { field = "lang", value = "en" } } }"#,
                r#"{ k: 4, filter: d.lang == "en" }"#,
            ),
            (
                r#"{ filter = { { field = "at.year", op = ">=", value = 2021 }, { field = "lang", op = "!=", value = "de" } } }"#,
                r#"{ k: 4, filter: d.at.year >= 2021 AND d.lang != "de" }"#,
            ),
            (
                r#"{ filter = { { field = "at.year", op = "<", value = 2009 }, { field = "at.year", op = ">", value = 2003 }, { field = "at.year", op = "<=", value = 2008 } } }"#,
                r#"{ k: 4, filter: d.at.year < 2009 AND d.at.year > 2003 AND d.at.year <= 2008 }"#,
            ),
            (
                r#"{ filter = { { field = "_key", op = "IN", value = { "k07", "k31", "none" } } } }"#,
                r#"{ k: 4, filter: d._key IN ["k07", "k31", "none"] }"#,
            ),
            (
                r#"{ filter = { { field = "_key", op = "IN", value = {} } } }"#,
                r#"{ k: 4, filter: d._key IN [] }"#,
            ),
            (
                r#"{ filter = { { field = "at.year", value = graph.null } } }"#,
                r#"{ k: 4, filter: d.at.year == null }"#,
            ),
            (
                r#"{ model_name = "b", filter = { { field = "lang", op = "==", value = "de" } } }"#,
                r#"{ k: 4, model: "b", filter: d.lang == "de" }"#,
            ),
        ] {
            let script = format!(
                r#"
                local options = {options}
                options.limit, options.threshold = 4, -1
                local shown = {{}}
                for i, hit in ipairs(graph.similarity("docs", {{ 1, 0.5 }}, options)) do shown[i] = hit.document._key end
                local rows = graph.query([==[FOR d IN VECTOR_SEARCH(docs, [1, 0.5]) OPTIONS {cgql} RETURN d._key]==])
                return {{ shown, rows }}"#
            );
            let both = host.answer(&script).await;
            assert_eq!(both[0], both[1], "{mode} {options}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_filter_that_says_nothing_is_refused() {
    let host = Host::empty();
    for (filter, message) in [
        (r#""lang""#, "`filter` must be a list, not text"),
        (r#"{ lang = "de" }"#, "`filter` must be a list"),
        (
            r#"{ { field = "lang", vlaue = "de" } }"#,
            "`filter[1]` does not fit: unknown field `vlaue`",
        ),
        (
            r#"{ { value = "de" } }"#,
            "`filter[1]` does not fit: missing field `field`",
        ),
        (
            r#"{ { field = "lang", value = nil } }"#,
            "`filter` compares `lang` with nothing",
        ),
        (
            r#"{ { field = "lang", op = "LIKE", value = "d%" } }"#,
            "`filter` compares `lang` with \"LIKE\"",
        ),
        (
            r#"{ { field = "lang", op = "IN", value = "de" } }"#,
            "`filter` needs a list for `lang` with IN",
        ),
        (
            r#"{ { field = "at..year", value = 1 } }"#,
            "`filter` names no field with \"at..year\"",
        ),
        (
            r#"{ { field = "", value = 1 } }"#,
            "`filter` names no field",
        ),
    ] {
        let script = format!(r#"graph.similarity("docs", {{ 1, 0 }}, {{ filter = {filter} }})"#);
        let failed = host.error(&script).await;
        assert!(failed.message.contains(message), "{filter}: {failed}");
        let caught = format!("local _, e = pcall(function() {script} end) return e.code");
        assert_eq!(host.answer(&caught).await, json!("validation_error"));
    }
}
