//! What a transaction does not take, and says so.

use cognigraph_core::MAX_BATCH_OPS;
use serde_json::json;

use crate::meddler::{edge, seed};
use crate::support::Host;

async fn small() -> Host {
    let host = Host::empty();
    let docs = vec![json!({ "_key": "a" }), json!({ "_key": "b" })];
    seed(&*host.store, "v", docs).await;
    edge(&*host.store, "v/a", "v/b").await;
    host
}

/// The code and the text of the error that `body` raises in a transaction.
async fn refusal(host: &Host, body: &str) -> (String, String) {
    let script = format!(
        "local ok, failed = pcall(graph.transaction, function() {body} end)
        assert(not ok, 'not refused')
        return {{ failed.code, failed.message }}"
    );
    let answer = host.answer(&script).await;
    let text = |at: usize| answer[at].as_str().unwrap_or_default().to_string();
    (text(0), text(1))
}

#[tokio::test]
async fn what_cannot_be_part_of_one() {
    let host = small().await;
    let write = r#"graph.update_document("v", "a", { n = 1 })"#;
    let link = r#"graph.upsert_edge("v/a", "v/b", "x", {}, { edge_collection = "links" })"#;
    let unseen = "has written to";
    let cases = [
        (
            r#"graph.transaction(function() end)"#.to_string(),
            "lua_script_error",
            "a transaction runs already",
        ),
        (
            r#"graph.batch({ { op = "delete", collection = "v", key = "a" } })"#.into(),
            "lua_script_error",
            "one batch already",
        ),
        (
            r#"graph.query([[FOR d IN v UPDATE d WITH { n: 1 } IN v]])"#.into(),
            "validation_error",
            "a query cannot write inside graph.transaction",
        ),
        (
            "return 1, 2".into(),
            "lua_script_error",
            "returned 2 values",
        ),
        (
            format!(r#"{write} graph.find_documents("v")"#),
            "validation_error",
            unseen,
        ),
        (
            format!(r#"{write} graph.query("FOR d IN v RETURN d")"#),
            "validation_error",
            unseen,
        ),
        (
            format!(r#"{write} graph.query("FOR d IN v COLLECT WITH COUNT INTO n RETURN n")"#),
            "validation_error",
            unseen,
        ),
        (
            format!(r#"{write} graph.text_search("v", "x", {{ fields = {{ "n" }} }})"#),
            "validation_error",
            unseen,
        ),
        (
            format!(r#"{write} graph.similarity("v", {{ 1 }})"#),
            "validation_error",
            unseen,
        ),
        (
            format!(r#"{link} graph.neighbors("v/a", {{ edge_collection = "links" }})"#),
            "validation_error",
            unseen,
        ),
        (
            format!(r#"{link} graph.traverse("v/a", {{ edge_collection = "links" }})"#),
            "validation_error",
            unseen,
        ),
        (
            format!(r#"{write} graph.traverse("v/a", {{ edge_collection = "links" }})"#),
            "validation_error",
            unseen,
        ),
        (
            r#"graph.create_document("v", { _key = "a" })"#.into(),
            "document_conflict",
            "v/a",
        ),
        (
            r#"graph.create_document("v", { _key = "c" })
            graph.create_document("v", { _key = "c" })"#
                .into(),
            "document_conflict",
            "v/c",
        ),
        (
            r#"graph.create_document("v", { _key = 1 })"#.into(),
            "validation_error",
            "`_key`",
        ),
        (
            r#"graph.create_document("links", { n = 1 })"#.into(),
            "validation_error",
            "is an edge collection",
        ),
        (
            r#"graph.upsert_edge("v/a", "v/b", "x", {}, { edge_collection = "v" })"#.into(),
            "validation_error",
            "is a document collection",
        ),
        (
            r#"graph.update_document("v", "missing", {})"#.into(),
            "document_not_found",
            "missing",
        ),
        (
            r#"graph.replace_document("v", "missing", {})"#.into(),
            "document_not_found",
            "missing",
        ),
        (
            r#"graph.delete_document("v", "a") graph.update_document("v", "a", {})"#.into(),
            "document_not_found",
            "v",
        ),
    ];
    for (body, code, text) in cases {
        let (got, message) = refusal(&host, &body).await;
        assert_eq!(got, code, "{body}: {message}");
        assert!(message.contains(text), "{body}: {message}");
    }
    let doc = host.store.get_document("v", "a").await.unwrap().unwrap();
    assert!(doc.get("n").is_none(), "{doc}");
}

#[tokio::test]
async fn the_same_mistakes_outside_have_the_same_codes() {
    let host = small().await;
    let both = [
        r#"graph.create_document("v", { _key = "a" })"#,
        r#"graph.create_document("v", { _key = 1 })"#,
        r#"graph.create_document("v", { _key = "" })"#,
        r#"graph.create_document("links", { n = 1 })"#,
        r#"graph.upsert_edge("v/a", "v/b", "x", {}, { edge_collection = "v" })"#,
        r#"graph.upsert_edge("nowhere", "v/b", "x", {}, { edge_collection = "links" })"#,
        r#"graph.update_document("v", "missing", {})"#,
        r#"graph.update_document("missing", "a", {})"#,
        r#"graph.replace_document("missing", "a", {})"#,
        r#"graph.delete_document("missing", "a")"#,
        r#"graph.get_document("missing", "a")"#,
        r#"graph.find_documents("missing")"#,
        r#"graph.neighbors("v/a", { edge_collection = "missing" })"#,
    ];
    for call in both {
        let code = |wrapped: &str| {
            let script = format!(
                "local ok, failed = pcall({wrapped})
                return ok and 'done' or failed.code"
            );
            let host = host.clone();
            async move { host.answer(&script).await }
        };
        let outside = code(&format!("function() {call} end")).await;
        let inside = code(&format!("graph.transaction, function() {call} end")).await;
        assert_eq!(inside, outside, "{call}");
    }
}

/// A read-only caller may read in one, and is told which call needs the scope.
#[tokio::test]
async fn a_caller_who_may_not_write_can_still_read() {
    let host = small().await.read_only();
    let read = r#"return graph.transaction(function() return #graph.find_documents("v") end)"#;
    assert_eq!(host.answer(read).await, json!(2));
    for write in [
        r#"graph.create_document("v", {})"#,
        r#"graph.query([[FOR d IN v UPDATE d WITH { n: 1 } IN v]])"#,
    ] {
        let (code, message) = refusal(&host, write).await;
        assert_eq!(code, "forbidden", "{message}");
        assert!(message.contains("documents:write"), "{message}");
    }
}

#[tokio::test]
async fn what_it_is_given_must_be_a_function() {
    let host = Host::empty();
    for call in [
        "graph.transaction()",
        "graph.transaction({})",
        "graph.transaction(function() end, {})",
    ] {
        let error = host.error(call).await;
        assert!(error.message.contains("graph.transaction"), "{error}");
        assert_eq!(error.line, Some(1), "{call}");
    }
}

/// Were the function to yield, the transaction would stay open.
#[tokio::test]
async fn it_cannot_be_left_in_the_middle() {
    let host = small().await;
    let answer = host
        .answer(
            r#"
            local inside = coroutine.create(function()
                graph.transaction(function()
                    graph.create_document("v", { _key = "c" })
                    coroutine.yield()
                end)
            end)
            local ok, failed = coroutine.resume(inside)
            return { ok, tostring(failed), graph.get_document("v", "c") == nil }"#,
        )
        .await;
    assert_eq!(answer[0], json!(false), "{answer}");
    assert!(answer[1].as_str().unwrap().contains("yield"), "{answer}");
    assert_eq!(answer[2], json!(true));
}

#[tokio::test]
async fn it_holds_as_many_writes_as_a_batch() {
    let host = Host::empty();
    let make = |count: usize| {
        format!(
            r#"graph.transaction(function()
                for n = 1, {count} do graph.create_document("many", {{ _key = "k" .. n }}) end
            end)"#
        )
    };
    let error = host.error(&make(MAX_BATCH_OPS + 1)).await;
    assert!(
        error
            .message
            .contains(&format!("at most {MAX_BATCH_OPS} writes")),
        "{error}"
    );
    assert!(host.store.list_collections().await.unwrap().is_empty());
    host.answer(&make(MAX_BATCH_OPS)).await;
    let count = host.store.document_count("many").await.unwrap();
    assert_eq!(count, Some(MAX_BATCH_OPS));
}

/// The error of the function keeps its table, its code and its place.
#[tokio::test]
async fn an_error_passes_through_unchanged() {
    let host = small().await;
    let answer = host
        .answer(
            r#"
            local mine = { reason = "mine" }
            local _, first = pcall(graph.transaction, function() error(mine) end)
            local _, second = pcall(graph.transaction, function() error("text", 0) end)
            local _, third = pcall(graph.transaction, function()
                graph.update_document("v", "missing", {})
            end)
            return { rawequal(first, mine), second, third.code, third.line }"#,
        )
        .await;
    assert_eq!(answer, json!([true, "text", "document_not_found", 6]));
    let error = host
        .error(
            "local function deep()
                error({ message = 'from below' })
            end
            graph.transaction(function()
                deep()
            end)",
        )
        .await;
    assert_eq!(error.line, Some(2), "{error}");
    assert_eq!(
        error.raised.as_deref(),
        Some(&json!({ "message": "from below" }))
    );
    let traceback = error.traceback.unwrap();
    assert!(traceback.contains("script:5:"), "{traceback}");
    // The next error has its own place.
    let error = host
        .error(
            "pcall(graph.transaction, function()
                error('first')
            end)
            error('second')",
        )
        .await;
    assert_eq!(error.line, Some(4), "{error}");
}
